use std::path::Path;
use std::process::Command;

use lane::Repo;
use machines::approach::{Event, State};
use machines::{Machine, step};
use wf::{Cause, Cx, Gathered, Outcome, RefusedTry, ReviewAsk, Stop, Try, Workspace};

use crate::arm::fill;
use crate::issue_work::rounds::NO_APPROACH_LEFT;

pub const GATHERED: &str = "earlier-tries.md";
pub const FIXES_BEFORE_A_REVIEW_CHOOSES: u32 = 2;

const REPORT_CHARS: usize = 1500;
const FILES_SHOWN: usize = 40;

const ABOUT: &str = "# The tries at this issue that were given up

A review found the design of each one wrong and asked for another approach. The oldest is first.";
const TO_THE_SESSION: &str = "This is a new try at the issue. A review found the design of the last one wrong, and {account} tells what each earlier try did, what reviews found in it and why it was given up. Read it before you edit. Take another approach, and do differently what the last review says a new try has to do differently.{tree} The last try is kept at commit {commit}. Take from it the parts that were right, such as with `git show {commit}:PATH`, and leave the rest.{asked}";
const PUT_BACK: &str = " The work tree is as the base branch has it.";
const ASKED_OF_THE_SESSION: &str = " The pull request was sent back in an earlier try, and what settled that is gone with the code: settle everything {account} says the pull request asked for in this try too.";
const ASKED_OF_THE_REVIEWER: &str =
    " Check too that this try settles everything {account} says the pull request asked for.";
const OWNER_SAID: &str = " In {previous}, owner_said is what the operator wrote about this unit, oldest first: follow it, and the newer note where two differ.";
const TO_THE_REVIEWER: &str = "Earlier tries at this issue were given up, and {account} tells what each one did, what reviews found in it and why. Check that this try does differently what the last of those reviews asked for. Do not ask for something an earlier review had sent back.";
const NO_MORE: &str = "The unit has had every new approach it gets, so asking for another leaves it stuck for the operator.";
const STUCK: &str = "A review asked for another approach, and this unit has had the two it gets.";

pub enum After {
    StartsOver,
    Ends(Outcome),
}

pub struct Approach {
    state: State,
    fixes_asked: u32,
    has_work: bool,
    given_up: Option<GivenUp>,
}

struct GivenUp {
    account: Gathered,
    last: RefusedTry,
    sent_back_on_the_pull_request: bool,
}

impl GivenUp {
    fn asked(&self, told: &str, account: &str) -> String {
        match self.sent_back_on_the_pull_request {
            true => fill(told, &[("account", account)]),
            false => String::new(),
        }
    }
}

impl Approach {
    pub fn begin(cx: &mut Cx<'_>, workspace: &Workspace) -> Result<(Approach, Workspace), Stop> {
        let tries = cx.tries()?;
        let state = stands(&tries)?;
        let (now, earlier) = match tries.split_last() {
            Some((now, earlier)) => (now.clone(), earlier.to_vec()),
            None => (Try::default(), Vec::new()),
        };
        let fixes_asked = u32::try_from(now.fixes.len()).unwrap_or(u32::MAX);
        let Some(last) = earlier.last().and_then(|given_up| given_up.refused.clone()) else {
            let first = Approach {
                state,
                fixes_asked,
                has_work: true,
                given_up: None,
            };
            return Ok((first, workspace.clone()));
        };
        let repo = cx.repo().clone();
        let account = cx.gather(workspace, GATHERED, |tree| {
            Ok::<_, String>(format!("{ABOUT}\n\n{}\n", told(&earlier, &repo, tree)?))
        })?;
        let starts_over = starts_over(state);
        let (state, tree) = if starts_over {
            let put_back = cx.start_over(workspace, &last)?;
            (moved(cx, state, Event::TreePutBack)?, put_back)
        } else {
            (state, workspace.clone())
        };
        let later = Approach {
            state,
            fixes_asked,
            has_work: !starts_over,
            given_up: Some(GivenUp {
                account,
                last,
                sent_back_on_the_pull_request: earlier
                    .iter()
                    .any(|one| !one.asked_on_the_pull_request.is_empty()),
            }),
        };
        Ok((later, tree))
    }

    pub fn fixes_asked(&self) -> u32 {
        self.fixes_asked
    }

    pub fn has_work(&self) -> bool {
        self.has_work
    }

    pub fn earlier_tries(&self) -> Option<&Gathered> {
        self.given_up.as_ref().map(|given_up| &given_up.account)
    }

    pub fn last_refused(&self) -> Option<&str> {
        self.given_up
            .as_ref()
            .map(|given_up| given_up.last.commit.as_str())
    }

    pub fn told_to_the_session(&self, previous: Option<&Gathered>) -> Option<String> {
        let given_up = self
            .given_up
            .as_ref()
            .filter(|it| it.last.put_back || !self.has_work)?;
        let GivenUp { account, last, .. } = given_up;
        let told = fill(
            TO_THE_SESSION,
            &[
                ("account", &named(account)),
                ("commit", &last.commit),
                ("tree", if self.has_work { "" } else { PUT_BACK }),
                (
                    "asked",
                    &given_up.asked(ASKED_OF_THE_SESSION, &named(account)),
                ),
            ],
        );
        let owner_said = previous
            .filter(|_| !self.has_work)
            .map(|previous| fill(OWNER_SAID, &[("previous", &named(previous))]));
        Some(told + &owner_said.unwrap_or_default())
    }

    pub fn tell_the_reviewer(&self, review: &mut ReviewAsk) {
        let Some(given_up) = &self.given_up else {
            return;
        };
        let account = &given_up.account;
        let told = fill(TO_THE_REVIEWER, &[("account", account.name())]);
        let asked = given_up.asked(ASKED_OF_THE_REVIEWER, account.name());
        review.prompt = format!("{} {told}{asked}", review.prompt);
        if matches!(self.state, State::Third | State::NoneLeft) {
            review.prompt = format!("{} {NO_MORE}", review.prompt);
        }
        review.read_first.push(account.clone());
    }
}

fn named(gathered: &Gathered) -> String {
    format!("`{}`", gathered.relative_path().display())
}

fn starts_over(state: State) -> bool {
    state.on(Event::TreePutBack).is_some()
}

pub fn after_a_refusal(cx: &mut Cx<'_>, workspace: &Workspace) -> Result<After, Stop> {
    let mut events = events_of(&cx.tries()?);
    let asked = events.pop();
    let before = followed(&events)?;
    let state = match asked {
        Some(event) => moved(cx, before, event)?,
        None => before,
    };
    if starts_over(state) {
        return Ok(After::StartsOver);
    }
    cx.name_cause(NO_APPROACH_LEFT);
    let why = String::from(STUCK);
    with_every_try(cx, workspace, Outcome::Cant { why }).map(After::Ends)
}

pub fn after_landing(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    outcome: Outcome,
) -> Result<After, Stop> {
    let asked_last = matches!(&cx.tries()?[..], [.., given_up, now]
        if *now == Try::default()
            && given_up.refused.as_ref().is_some_and(|refused| !refused.put_back));
    if matches!(outcome, Outcome::Cant { .. }) && asked_last {
        return after_a_refusal(cx, workspace);
    }
    with_every_try(cx, workspace, outcome).map(After::Ends)
}

pub fn with_every_try(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    outcome: Outcome,
) -> Result<Outcome, Stop> {
    if !matches!(outcome, Outcome::Cant { .. }) {
        return Ok(outcome);
    }
    let mut tries = cx.tries()?;
    if tries.len() < 2 {
        return Ok(outcome);
    }
    tries.retain(|one| *one != Try::default());
    let account = told(&tries, cx.repo(), workspace).map_err(unread)?;
    Ok(cx.add_to_why(outcome, &format!("# Every try at it\n\n{account}")))
}

fn events_of(tries: &[Try]) -> Vec<Event> {
    tries
        .iter()
        .filter_map(|one| one.refused.as_ref())
        .flat_map(|refused| {
            [
                Some(Event::AnotherAsked),
                refused.put_back.then_some(Event::TreePutBack),
            ]
        })
        .flatten()
        .collect()
}

fn followed(events: &[Event]) -> Result<State, Stop> {
    events
        .iter()
        .try_fold(State::INITIAL, |state, event| step(state, *event))
        .map_err(|illegal| unread(illegal.to_string()))
}

fn stands(tries: &[Try]) -> Result<State, Stop> {
    followed(&events_of(tries))
}

fn moved(cx: &Cx<'_>, from: State, event: Event) -> Result<State, Stop> {
    let to = step(from, event).map_err(|illegal| unread(illegal.to_string()))?;
    tracing::info!(
        name: "approach.moved",
        machine = State::NAME,
        unit = cx.unit().0,
        attempt = cx.attempt(),
        from = %from,
        event = %event,
        to = %to,
        "approach.moved"
    );
    Ok(to)
}

fn unread(why: String) -> Stop {
    Stop::GatherFailed {
        name: GATHERED.to_owned(),
        why,
        cause: Cause::Unclassified,
    }
}

fn told(tries: &[Try], repo: &Repo, tree: &Workspace) -> Result<String, String> {
    let told: Vec<String> = (1..)
        .zip(tries)
        .map(|(number, one)| told_of(number, one, repo, tree))
        .collect::<Result<_, _>>()?;
    Ok(told.join("\n\n"))
}

fn told_of(number: usize, one: &Try, repo: &Repo, tree: &Workspace) -> Result<String, String> {
    let commit = one
        .refused
        .as_ref()
        .map(|refused| &refused.commit)
        .or(one.fixes.last().map(|round| &round.commit));
    let mut parts = vec![match commit {
        Some(commit) => format!("## Try {number}, at commit {commit}"),
        None => format!("## Try {number}"),
    }];
    let reports = match &one.reports[..] {
        [first, .., last] => vec![("Its first report:", first), ("Its last report:", last)],
        [only] => vec![("Its report:", only)],
        [] => Vec::new(),
    };
    parts.extend(
        reports
            .into_iter()
            .map(|(which, report)| format!("{which}\n\n{}", quoted(report))),
    );
    if let Some(commit) = commit {
        parts.push(files_changed(repo, tree, commit)?);
    }
    parts.extend((1..).zip(&one.fixes).map(|(round, asked)| {
        format!(
            "Review {round} asked for fixes:\n\n{}",
            asked.findings.trim()
        )
    }));
    parts.extend(one.asked_on_the_pull_request.iter().map(|asked| {
        format!(
            "The pull request asked for this, and a later try has to settle it too:\n\n{}",
            asked.trim()
        )
    }));
    parts.extend(one.refused.as_ref().map(|refused| {
        format!(
            "A review asked for another approach:\n\n{}",
            refused.why.trim()
        )
    }));
    Ok(parts.join("\n\n"))
}

fn quoted(report: &str) -> String {
    let report = report.trim();
    let mut shown: String = report.chars().take(REPORT_CHARS).collect();
    if shown.len() < report.len() {
        shown.push_str(" …");
    }
    shown
        .lines()
        .map(|line| format!("> {line}").trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

fn files_changed(repo: &Repo, tree: &Workspace, commit: &str) -> Result<String, String> {
    let Ok(start) = repo.own_changes_start(&tree.base, commit) else {
        return Ok(String::from(
            "The files it changed are not known, since its commit is gone.",
        ));
    };
    let listed = git(&tree.path, &["diff", "--name-only", &start, commit])?;
    let files: Vec<&str> = listed.lines().collect();
    let mut lines: Vec<String> = files
        .iter()
        .take(FILES_SHOWN)
        .map(|file| format!("- `{file}`"))
        .collect();
    if let Some(more @ 1..) = files.len().checked_sub(FILES_SHOWN) {
        lines.push(format!("- and {more} more"));
    }
    Ok(format!("The files it changed:\n\n{}", lines.join("\n")))
}

fn git(tree: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .current_dir(tree)
        .args(args)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
