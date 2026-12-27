use std::collections::BTreeMap;

use super::{Finished, STACK_LANDER_STATUS, Stack, StackLander};
use crate::Error;
use crate::brings_back::lost_in;
use crate::fence::merged_tree;
use crate::latest_checks::{an_earlier_run_failed_or_was_held, holding_a_landing};
use crate::pull_request::{AWAITS_A_REVIEW, CheckState, Standing, changes_asked_for, is_ancestor};
use crate::remarks_heard::HeardOnBranches;

const CHECKS_OF_A_COMMIT: &str = "query=query ChecksOfACommit($owner:String!,$name:String!,$commit:GitObjectID!,$endCursor:String){repository(owner:$owner,name:$name){object(oid:$commit){... on Commit{statusCheckRollup{contexts(first:100,after:$endCursor){nodes{... on CheckRun{name status conclusion startedAt checkSuite{workflowRun{workflow{name}}}} ... on StatusContext{context state}} pageInfo{hasNextPage endCursor}}}}}}}";
const CHECKS_OF_A_PAGE: &str = "[.data.repository.object.statusCheckRollup.contexts.nodes[]? | .workflowName = .checkSuite.workflowRun.workflow.name]";

pub(super) enum Lands {
    As(String),
    NotOnAMovedBranch,
    Without { at: usize, why: String },
}

struct Listed {
    head: String,
    is_sent_back: bool,
}

#[derive(Default)]
pub(super) struct ListedNow {
    open: BTreeMap<u64, Listed>,
    a_check_started_since: bool,
}

impl ListedNow {
    fn of(open: &[Finished]) -> ListedNow {
        let listed = |one: &Finished| Listed {
            head: one.head().to_owned(),
            is_sent_back: one.is_sent_back(),
        };
        ListedNow {
            open: open.iter().map(|one| (one.number(), listed(one))).collect(),
            a_check_started_since: false,
        }
    }

    pub(super) fn a_check_starts(&mut self) {
        self.a_check_started_since = true;
    }

    fn why_left(&self, number: u64, head: &str) -> Option<Left> {
        match self.open.get(&number) {
            None => Some(Left::Closed),
            Some(now) if now.head != head => Some(Left::Replaced),
            Some(now) => now.is_sent_back.then_some(Left::SentBack),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Left {
    SentBack,
    Closed,
    Replaced,
}

impl Left {
    fn why(self) -> &'static str {
        match self {
            Left::SentBack => "it was sent back",
            Left::Closed => "it was closed, or merges into another branch now",
            Left::Replaced => "its branch has another head now",
        }
    }
}

impl Finished {
    fn is_sent_back(&self) -> bool {
        self.viewed.status_check_rollup.iter().any(|check| {
            check.context.as_deref() == Some(STACK_LANDER_STATUS)
                && check.standing() == Standing::Failed
        })
    }
}

impl StackLander {
    pub(super) fn listed(&mut self) -> Result<Vec<Finished>, Error> {
        let open = self.details(&self.candidates()?)?;
        self.listed_now = ListedNow::of(&open);
        Ok(open)
    }

    pub(super) fn look_who_left_since_a_check(&mut self) {
        if !std::mem::take(&mut self.listed_now.a_check_started_since) {
            return;
        }
        let numbers: Vec<_> = self
            .still_to_land
            .iter()
            .flat_map(|waiting| waiting.keys().copied())
            .collect();
        match self.details(&numbers) {
            Ok(open) => self.listed_now = ListedNow::of(&open),
            Err(why) => {
                tracing::warn!(name: "stack_lander.list_not_read_again", why = %why, "stack_lander.list_not_read_again")
            }
        }
    }

    fn why_left(&self, one: &Finished) -> Option<Left> {
        self.listed_now.why_left(one.number(), one.head())
    }

    pub(super) fn has_left(&self, one: &Finished) -> bool {
        self.why_left(one).is_some()
    }

    pub(super) fn passes_over_if_it_left(&mut self, one: &Finished) -> bool {
        let Some(left) = self.why_left(one) else {
            return false;
        };
        tracing::info!(name: "stack_lander.left_during_the_round", pull_request = one.number(), head = one.head(), why = left.why(), "stack_lander.left_during_the_round");
        if left != Left::Replaced {
            self.no_longer_waits(&[one.number()]);
        }
        true
    }

    pub(super) fn any_left_before_the_next_check(&mut self, stack: &Stack) -> bool {
        self.look_who_left_since_a_check();
        stack.on.iter().any(|one| self.has_left(one))
    }

    pub(super) fn lands(&mut self, stack: &Stack) -> Result<Lands, Error> {
        let numbers = super::numbers(&stack.on);
        let open = self.details(&numbers)?;
        self.listed_now
            .open
            .retain(|number, _| !numbers.contains(number));
        self.listed_now.open.extend(ListedNow::of(&open).open);
        let root = &self.repo.root;
        self.git.run(root, &["fetch", "-q", &self.repo.remote])?;
        let tip = format!("refs/remotes/{}/{}", self.repo.remote, self.repo.branch);
        if self.git.run(root, &["rev-parse", "--verify", &tip])? != stack.base {
            return Ok(Lands::NotOnAMovedBranch);
        }
        let heard = HeardOnBranches::read(&self.git, &self.repo)?;
        let mut moved = Vec::new();
        for (at, checked) in stack.on.iter().enumerate() {
            let now = open.iter().find(|one| one.number() == checked.number());
            let Some(now) = now else {
                let why = format!(
                    "it was closed, or merges into another branch than {} now",
                    self.repo.branch
                );
                return Ok(Lands::Without { at, why });
            };
            if let Some(why) = self.why_withdrawn(checked, now)? {
                return Ok(Lands::Without { at, why });
            }
            if self.unheard_on(now, &heard)? > 0 {
                let why = String::from("a remark on it was not heard by its unit yet");
                return Ok(Lands::Without { at, why });
            }
            if now.head() != checked.head() {
                moved.push((checked, now));
            }
        }
        self.with_moves_that_change_no_file(stack, &moved)
            .map(Lands::As)
    }

    fn why_withdrawn(&self, checked: &Finished, now: &Finished) -> Result<Option<String>, Error> {
        if now.is_draft {
            return Ok(Some(String::from("it was turned into a draft")));
        }
        let (was, is) = (checked.head(), now.head());
        let checks = if was == is {
            now.viewed.status_check_rollup.clone()
        } else {
            if !self.is_part_of(was, is)? {
                return Ok(Some(format!(
                    "its branch was rewritten: {is} does not hold {was}, which was checked"
                )));
            }
            self.checks_of(was)?
        };
        let speaks_against = holding_a_landing(&checks).into_iter().find_map(|check| {
            let name = check.named();
            match check.standing() {
                Standing::Failed => Some(format!("{name} failed on {was}")),
                Standing::NeedsApproval => Some(format!(
                    "{name} waits until a person approves its run on {was}"
                )),
                Standing::Pending => Some(format!("{name} runs again on {was}")),
                Standing::Cancelled => (was == is
                    || an_earlier_run_failed_or_was_held(&checks, check))
                .then(|| format!("the latest run of {name} was cancelled on {was}")),
                Standing::Passed | Standing::Skipped => None,
            }
        });
        if speaks_against.is_some() {
            return Ok(speaks_against);
        }
        if !changes_asked_for(&now.viewed, was).is_empty() {
            return Ok(Some(format!("a review asks for changes to {was}")));
        }
        Ok(now
            .viewed
            .awaits_a_review()
            .then(|| format!("it {AWAITS_A_REVIEW} now")))
    }

    fn is_part_of(&self, was: &str, is: &str) -> Result<bool, Error> {
        let root = &self.repo.root;
        let commit = format!("{is}^{{commit}}");
        let fetched = self.git.ran(root, &["cat-file", "-e", &commit])?;
        Ok(fetched.code == Some(0) && is_ancestor(&self.git, root, was, is)?)
    }

    fn checks_of(&self, commit: &str) -> Result<Vec<CheckState>, Error> {
        let args = [
            "api",
            "graphql",
            "--paginate",
            "-f",
            CHECKS_OF_A_COMMIT,
            "-F",
            "owner={owner}",
            "-F",
            "name={repo}",
            "-f",
            &format!("commit={commit}"),
            "--jq",
            CHECKS_OF_A_PAGE,
        ];
        let shown = self.gh.run(&self.repo.root, &args)?;
        serde_json::Deserializer::from_str(&shown)
            .into_iter::<Vec<CheckState>>()
            .collect::<Result<Vec<_>, _>>()
            .map(|pages| pages.concat())
            .map_err(|error| Error::GhAnswer {
                asked: format!("the checks of {commit}"),
                answer: self.gh.answer_in_an_error(&shown),
                why: error.to_string(),
            })
    }

    fn with_moves_that_change_no_file(
        &mut self,
        stack: &Stack,
        moved: &[(&Finished, &Finished)],
    ) -> Result<String, Error> {
        let mut commit = stack.commit.clone();
        if moved.is_empty() {
            return Ok(commit);
        }
        let tree = self.tree();
        let dropped = self.moved_back_from(&tree)?;
        for (checked, now) in moved {
            let head = now.head();
            let held = is_ancestor(&self.git, &tree, head, &commit)?;
            let changes_no_file = held
                || merged_tree(&self.git, &tree, &commit, head)?.as_ref() == Some(&stack.files);
            let brings_back = !held
                && lost_in(
                    &self.git,
                    &tree,
                    &self.repo,
                    &now.head_ref_name,
                    &[head],
                    dropped.clone(),
                )?
                .is_some();
            let lands_too = changes_no_file && !brings_back;
            if lands_too && !held {
                let message = format!(
                    "Merge what was pushed to pull request #{} during its check, which changes no file",
                    now.number()
                );
                commit = self.merge_commit(&tree, &stack.files, [&commit, head], &message)?;
            }
            tracing::info!(name: "stack_lander.moved_during_its_check", pull_request = now.number(), checked = checked.head(), head, changes_no_file, brings_back, lands_too, "stack_lander.moved_during_its_check");
        }
        for passed in [&mut self.passed, &mut self.passed_this_round] {
            if let Some(by) = passed.get(&stack.commit).copied() {
                super::raise(passed, &commit, by);
            }
        }
        Ok(commit)
    }
}
