use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use globset::GlobSet;
use wf::guard::Advice;
use wf::report::shell::git::{Act, Does, GitCall, what_git_would_do};
use wf::report::shell::{Ran, RanIn};
use wf::shell_join;

use super::words::{Pull, Rebase, Reset, Rewriting, asks_to_rebase};
use crate::forced_push::clone::{BRANCHES, CloneHere, REMOTE_BRANCHES};
use crate::forced_push::fetched::Fetch;
use crate::forced_push::judged::{is_inside, named};
use crate::git_words::subcommand;

const HEAD: &str = "HEAD";
const UPSTREAM: &str = "@{upstream}";
const EVERY_REMOTE: &str = "--remotes";
const REBASES_UNDER_WAY: [&str; 2] = ["rebase-merge/head-name", "rebase-apply/head-name"];
const ADDS_COMMITS: [&str; 5] = ["commit", "merge", "cherry-pick", "revert", "am"];
const SWITCHES: [&str; 2] = ["switch", "checkout"];
const ALSO_WHEN_NOTHING_MOVED: &str = "--force-rebase";
const A_NEW_MESSAGE: &str = "WHAT THIS CHANGES";
const A_NEW_BRANCH: &str = "NEW-BRANCH";

pub struct Custom {
    pub rewritten: GlobSet,
    pub squashes: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum HeadThen {
    #[default]
    AsItIsNow,
    WithNewCommits,
    On(String),
    NotKnown,
}

struct Here<'a> {
    clone: CloneHere<'a>,
    checkout: &'a Path,
    head: &'a HeadThen,
    branch: Option<String>,
    follows_a_fetch: bool,
    is_the_only_command: bool,
    is_where_the_session_is: bool,
    custom: &'a Custom,
}

pub fn judged(
    calls: &[&RanIn],
    commands: usize,
    session_is_in: &Path,
    custom: &Custom,
) -> anyhow::Result<Option<Advice>> {
    let mut heads: BTreeMap<PathBuf, HeadThen> = BTreeMap::new();
    let mut follows_a_fetch = false;
    for found in calls {
        let ran = &found.ran;
        let call = match &found.folder {
            Some(folder) => what_git_would_do(ran, folder)?,
            None => None,
        };
        if let Some(GitCall {
            checkout: Some(checkout),
            does,
            ..
        }) = call
        {
            let rewriting = Rewriting::of(&ran.args).filter(|rewriting| {
                does != Does::OnlyReads || matches!(rewriting, Rewriting::Rebase(_))
            });
            let top = checkout.work_tree.as_ref().unwrap_or(&checkout.git_dir);
            let is_rebasing = REBASES_UNDER_WAY
                .iter()
                .any(|file| checkout.git_dir.join(file).exists());
            let head = heads.entry(checkout.git_dir.clone()).or_default();
            if let Some(rewriting) = rewriting
                && !is_rebasing
                && *head != HeadThen::NotKnown
            {
                let clone = CloneHere { folder: top };
                let branch = match &head {
                    HeadThen::On(branch) => Some(branch.clone()),
                    _ => branch_of(&clone)?,
                };
                let here = Here {
                    clone,
                    checkout: top,
                    head,
                    branch,
                    follows_a_fetch,
                    is_the_only_command: commands == 1,
                    is_where_the_session_is: is_inside(session_is_in, top),
                    custom,
                };
                if let Some(advice) = here.judged(ran, &rewriting, &does)? {
                    return Ok(Some(advice));
                }
            }
            let next = head.after(ran, &does);
            *head = next;
        }
        follows_a_fetch |= Fetch::of(&ran.args).is_some();
    }
    Ok(None)
}

fn branch_of(clone: &CloneHere<'_>) -> anyhow::Result<Option<String>> {
    let head = clone
        .git(&["symbolic-ref", "--quiet", HEAD])
        .bytes_or_none_at_exit_1()?;
    Ok(head.map(|name| {
        let name = String::from_utf8_lossy(&name).trim().to_owned();
        short(&name).to_owned()
    }))
}

fn short(branch: &str) -> &str {
    branch.strip_prefix(BRANCHES).unwrap_or(branch)
}

impl HeadThen {
    fn after(&self, ran: &Ran, does: &Does) -> HeadThen {
        let Some((name, _)) = subcommand(&ran.args).filter(|_| *does != Does::OnlyReads) else {
            return self.clone();
        };
        let acts = match does {
            Does::Acts(acts) => Some(acts),
            _ => None,
        };
        let moves_the_branch = acts.is_none_or(|acts| {
            acts.iter()
                .any(|act| matches!(act, Act::MovesBranch { .. }))
        });
        if SWITCHES.contains(&name) {
            let to = acts.and_then(|acts| {
                acts.iter().find_map(|act| match act {
                    Act::Switches { to } => Some(to.clone()),
                    _ => None,
                })
            });
            return match to {
                _ if moves_the_branch => HeadThen::NotKnown,
                Some(to) => HeadThen::On(to),
                None => self.clone(),
            };
        }
        let amends = matches!(Rewriting::of(&ran.args), Some(Rewriting::Amend));
        match (self, name) {
            (HeadThen::NotKnown, _) | (_, "rebase") => HeadThen::NotKnown,
            (_, "reset") if moves_the_branch => HeadThen::NotKnown,
            (HeadThen::On(_), name) if ADDS_COMMITS.contains(&name) => HeadThen::NotKnown,
            (_, name) if ADDS_COMMITS.contains(&name) && !amends => HeadThen::WithNewCommits,
            _ => self.clone(),
        }
    }
}

impl Here<'_> {
    fn judged(
        &self,
        ran: &Ran,
        rewriting: &Rewriting<'_>,
        does: &Does,
    ) -> anyhow::Result<Option<Advice>> {
        let rebased = match rewriting {
            Rewriting::Rebase(rebase) => rebase.names_a_branch(),
            _ => None,
        };
        let branch = rebased.or(self.branch.as_deref()).map(short);
        if branch.is_some_and(|branch| self.custom.rewritten.is_match(branch)) {
            return Ok(None);
        }
        match rewriting {
            Rewriting::Amend => self.amend(does),
            Rewriting::Rebase(rebase) => self.rebase(ran, rebase),
            Rewriting::Pull(pull) => self.pull(pull),
            Rewriting::Reset(reset) => self.reset(reset),
        }
    }

    fn at(&self, revision: &str) -> String {
        let HeadThen::On(branch) = self.head else {
            return revision.to_owned();
        };
        if let Some(rest) = revision.strip_prefix(HEAD) {
            format!("{branch}{rest}")
        } else if revision.starts_with("@{") {
            format!("{branch}{revision}")
        } else if let Some(rest) = revision.strip_prefix('@') {
            format!("{branch}{rest}")
        } else {
            revision.to_owned()
        }
    }

    fn counts_from_a_moved_head(&self, revision: &str) -> bool {
        *self.head == HeadThen::WithNewCommits
            && (revision.starts_with(HEAD)
                || (revision.starts_with('@') && !revision.starts_with("@{")))
    }

    fn held(&self, range: &[&str], by: &[&str]) -> anyhow::Result<Vec<String>> {
        let every = self.clone.lines(&[&["rev-list"], range].concat())?;
        let not_held = [&["rev-list"], range, &["--not"], by].concat();
        let not_held = self.clone.lines(&not_held)?;
        Ok(every
            .into_iter()
            .filter(|id| !not_held.contains(id))
            .collect())
    }

    fn holder(&self, id: &str) -> anyhow::Result<String> {
        let holders = self.clone.lines(&[
            "for-each-ref",
            "--format=%(refname) %(symref)",
            "--contains",
            id,
            REMOTE_BRANCHES,
        ])?;
        let holders: Vec<&str> = holders
            .iter()
            .filter_map(|line| line.trim_end().strip_prefix(REMOTE_BRANCHES))
            .filter(|name| !name.contains(' '))
            .collect();
        let own = holders.iter().find(|name| {
            let tracked = name.split_once('/').map(|(_, tracked)| tracked);
            tracked.is_some() && tracked == self.branch.as_deref()
        });
        Ok(own
            .or(holders.first())
            .map_or("a remote", |name| name)
            .to_owned())
    }

    fn told(&self, pushed: &[String]) -> anyhow::Result<String> {
        let holder = match pushed.first() {
            Some(newest) => self.holder(newest)?,
            None => String::from("a remote"),
        };
        Ok(format!(
            "{holder} already has: {}. Pushing the result would need force, which can drop what others built on them",
            named(&self.clone.described(pushed)?)
        ))
    }

    fn git(&self, does: &[&str]) -> String {
        let mut words = vec![String::from("git")];
        if !self.is_where_the_session_is {
            words.extend([String::from("-C"), self.checkout.display().to_string()]);
        }
        words.extend(does.iter().map(|word| (*word).to_owned()));
        shell_join(&words)
    }

    fn amend(&self, does: &Does) -> anyhow::Result<Option<Advice>> {
        if *self.head == HeadThen::WithNewCommits {
            return Ok(None);
        }
        let tip = self.at(HEAD);
        if self.clone.commit(&tip)?.is_none() {
            return Ok(None);
        }
        let pushed = self.held(&["--max-count=1", &tip], &[EVERY_REMOTE])?;
        let Some(id) = pushed.first() else {
            return Ok(None);
        };
        let changes_no_file = match does {
            Does::Acts(acts) => acts
                .iter()
                .any(|act| matches!(act, Act::Commits { files, .. } if files.is_empty())),
            _ => false,
        };
        let instead = if changes_no_file && self.is_the_only_command {
            String::from(
                "Nothing is staged, so only the commit itself would change. Leave it as it was pushed, and say what it lacks in the next commit or the pull request.",
            )
        } else if self.custom.squashes {
            format!(
                "Make a new commit that is squashed into it later: the same command with `--fixup={id}` in place of `--amend` and of any message, as in `{}`.",
                self.git(&["commit", &format!("--fixup={id}")])
            )
        } else {
            format!(
                "Make a new commit: the same command without `--amend` and `--no-edit`, with a message of its own, as in `{}`.",
                self.git(&["commit", "-m", A_NEW_MESSAGE])
            )
        };
        Ok(Some(Advice {
            reason: format!(
                "This amend would replace a commit that {}.",
                self.told(&pushed)?
            ),
            instead,
        }))
    }

    fn rebase(&self, ran: &Ran, rebase: &Rebase) -> anyhow::Result<Option<Advice>> {
        let named_revisions = rebase.operands.iter().chain(&rebase.onto);
        if named_revisions
            .into_iter()
            .any(|revision| self.counts_from_a_moved_head(revision))
        {
            return Ok(None);
        }
        let tip = rebase
            .names_a_branch()
            .map_or_else(|| self.at(HEAD), str::to_owned);
        if rebase.from_the_root {
            if self.clone.commit(&tip)?.is_none() {
                return Ok(None);
            }
            let commits = self.clone.lines(&["rev-list", &tip])?;
            let pushed = self.held(&[&tip], &[EVERY_REMOTE])?;
            return self.copies(&commits, &pushed, None);
        }
        let base = rebase.operands.first().map_or(UPSTREAM, String::as_str);
        let mut args = ran.args.clone();
        if let HeadThen::On(branch) = self.head
            && rebase.names_a_branch().is_none()
        {
            if rebase.operands.is_empty() {
                args.push(self.at(UPSTREAM));
            } else {
                for arg in &mut args {
                    if *arg == base {
                        *arg = self.at(base);
                    }
                }
            }
            args.push(branch.clone());
        }
        if self.follows_a_fetch
            && let Some(at) = args.iter().position(|arg| arg == "rebase")
        {
            args.insert(at + 1, ALSO_WHEN_NOTHING_MOVED.to_owned());
        }
        let onto = rebase.onto.as_deref().unwrap_or(base);
        let merge = if self.has_all_of(&self.at(onto), &tip)? && !self.follows_a_fetch {
            None
        } else if onto == UPSTREAM {
            Some(self.git(&["merge"]))
        } else {
            Some(self.git(&["merge", onto]))
        };
        let (commits, pushed) = self.copied_by(args)?;
        self.copies(&commits, &pushed, merge)
    }

    fn has_all_of(&self, base: &str, tip: &str) -> anyhow::Result<bool> {
        let (Some(base), Some(tip)) = (self.clone.commit(base)?, self.clone.commit(tip)?) else {
            return Ok(false);
        };
        let asked = ["merge-base", "--is-ancestor", &base, &tip];
        let answer = self.clone.git(&asked).bytes_or_none_at_exit_1()?;
        Ok(answer.is_some())
    }

    fn copied_by(&self, args: Vec<String>) -> anyhow::Result<(Vec<String>, Vec<String>)> {
        let ran = Ran {
            program: String::from("git"),
            args_as_sh_splits_them: args.clone(),
            args,
            paths_named: Vec::new(),
            read_from: Vec::new(),
            code: None,
        };
        let Some(GitCall {
            does: Does::Acts(acts),
            ..
        }) = what_git_would_do(&ran, self.checkout)?
        else {
            return Ok((Vec::new(), Vec::new()));
        };
        let commits = acts.into_iter().find_map(|act| match act {
            Act::Rewrites { commits } => Some(commits),
            _ => None,
        });
        let commits = commits.unwrap_or_default();
        let pushed = commits
            .iter()
            .filter(|commit| commit.on_a_remote)
            .map(|commit| commit.id.clone())
            .collect();
        Ok((
            commits.into_iter().map(|commit| commit.id).collect(),
            pushed,
        ))
    }

    fn copies(
        &self,
        commits: &[String],
        pushed: &[String],
        merge: Option<String>,
    ) -> anyhow::Result<Option<Advice>> {
        let Some(newest) = pushed.first() else {
            return Ok(None);
        };
        let instead = if let Some(merge) = merge {
            format!(
                "On the branch itself, bring in what the base has with a merge: `{merge}`. It needs no force afterwards."
            )
        } else if pushed.len() < commits.len() {
            format!(
                "Leave the pushed commits as they are and correct them with a new commit on top. The commits that no remote has may still be rewritten, as in `{}`.",
                self.git(&["rebase", "-i", newest])
            )
        } else {
            String::from(
                "Leave the pushed commits as they are and correct them with a new commit on top.",
            )
        };
        Ok(Some(Advice {
            reason: format!(
                "This rebase would replace commits that {}.",
                self.told(pushed)?
            ),
            instead,
        }))
    }

    fn pull(&self, pull: &Pull<'_>) -> anyhow::Result<Option<Advice>> {
        if !self.pull_rebases(pull)? {
            return Ok(None);
        }
        let operands: Vec<&str> = pull
            .operands
            .iter()
            .map(String::as_str)
            .filter(|word| word.parse::<u32>().is_err())
            .collect();
        let base = match operands[..] {
            [] | [_] => self.at(UPSTREAM),
            [remote, refspec] => {
                let from = refspec.trim_start_matches('+');
                let from = from.split_once(':').map_or(from, |(from, _)| from);
                let full_name = format!("{BRANCHES}{}", short(from));
                match self.clone.tracked(remote, &full_name)? {
                    Some(tracked) => tracked.full_name,
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        let mut args = pull.before.to_vec();
        args.extend(["rebase", ALSO_WHEN_NOTHING_MOVED, &base].map(str::to_owned));
        if let HeadThen::On(branch) = self.head {
            args.push(branch.clone());
        }
        let (commits, pushed) = self.copied_by(args)?;
        let merge = self.git(&[&["pull", "--no-rebase"], &operands[..]].concat());
        self.copies(&commits, &pushed, Some(merge))
    }

    fn pull_rebases(&self, pull: &Pull<'_>) -> anyhow::Result<bool> {
        if let Some(rebases) = pull.rebases {
            return Ok(rebases);
        }
        if let Some(branch) = &self.branch
            && let Some(set) = self.setting(&format!("branch.{branch}.rebase"))?
        {
            return Ok(asks_to_rebase(&set));
        }
        if let Some(set) = pull.set_to_rebase {
            return Ok(set);
        }
        let set = self.setting("pull.rebase")?;
        Ok(set.is_some_and(|set| asks_to_rebase(&set)))
    }

    fn setting(&self, key: &str) -> anyhow::Result<Option<String>> {
        let answer = self
            .clone
            .git(&["config", "--get", key])
            .bytes_or_none_at_exit_1()?;
        Ok(answer.map(|answer| String::from_utf8_lossy(&answer).trim().to_owned()))
    }

    fn reset(&self, reset: &Reset) -> anyhow::Result<Option<Advice>> {
        let Some(branch) = &self.branch else {
            return Ok(None);
        };
        if self.counts_from_a_moved_head(&reset.to) {
            return Ok(None);
        }
        let tip = self.at(HEAD);
        let (Some(target), Some(_)) = (
            self.clone.commit(&self.at(&reset.to))?,
            self.clone.commit(&tip)?,
        ) else {
            return Ok(None);
        };
        let copies = format!("{REMOTE_BRANCHES}*/{branch}");
        let copies = self
            .clone
            .lines(&["for-each-ref", "--format=%(refname)", &copies])?;
        let by: Vec<&str> = if copies.is_empty() {
            vec![EVERY_REMOTE]
        } else {
            copies.iter().map(String::as_str).collect()
        };
        let range = format!("{target}..{tip}");
        let pushed = self.held(&[&range], &by)?;
        let Some(newest) = pushed.first() else {
            return Ok(None);
        };
        let every = self.clone.lines(&["rev-list", &range])?;
        let merges = self
            .clone
            .lines(&["rev-list", "--max-count=1", "--merges", &range])?;
        let mut instead = String::from("Leave them on the branch and commit on top of them.");
        if merges.is_empty() {
            instead.push_str(&format!(
                " To take back what they did, `{}` makes commits that undo them.",
                self.git(&["revert", "--no-edit", &format!("{}..{HEAD}", reset.to)])
            ));
        }
        if pushed.len() < every.len() {
            let mode = format!("--{}", reset.mode.unwrap_or("mixed"));
            instead.push_str(&format!(
                " To take off only the commits that were not pushed, `{}`.",
                self.git(&["reset", &mode, newest])
            ));
        }
        instead.push_str(&format!(
            " To start over from {}, make a new branch there: `{}`.",
            reset.to,
            self.git(&["switch", "-c", A_NEW_BRANCH, &reset.to])
        ));
        Ok(Some(Advice {
            reason: format!(
                "This reset would take commits off {branch} that {}.",
                self.told(&pushed)?
            ),
            instead,
        }))
    }
}

impl Rebase {
    fn names_a_branch(&self) -> Option<&str> {
        let at = usize::from(!self.from_the_root);
        self.operands.get(at).map(String::as_str)
    }
}
