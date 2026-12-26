use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::git::what_git_would_do;
use globset::GlobSet;
use wf::guard::Advice;
use wf::report::shell::git::{Act, Checkout, Does, GitCall};
use wf::report::shell::{Ran, RanIn};
use wf::shell_join;

use super::line::{HEAD, Line, SHORT_FOR_HEAD, Start, short};
use super::words::{Pull, Rebase, Reset, Rewriting, asks_to_rebase};
use crate::forced_push::clone::{BRANCHES, CloneHere, REMOTE_BRANCHES};
use crate::forced_push::fetched::Fetch;
use crate::forced_push::judged::{is_inside, named};
use crate::git_words::subcommand;

const UPSTREAM: &str = "@{upstream}";
const EVERY_REMOTE: &str = "--remotes";
const REBASES_UNDER_WAY: [&str; 2] = ["rebase-merge/head-name", "rebase-apply/head-name"];
const NAMES_THE_CHECKOUT: [&str; 2] = ["--git-dir", "--work-tree"];
const ENDS_THE_REVISIONS: &str = "--";
const ALSO_WHEN_NOTHING_MOVED: &str = "--force-rebase";
const A_NEW_MESSAGE: &str = "WHAT THIS CHANGES";
const A_NEW_BRANCH: &str = "NEW-BRANCH";

pub struct Custom {
    pub rewritten: GlobSet,
    pub squashes: bool,
}

struct Copied {
    every: Vec<String>,
    pushed: Vec<String>,
}

struct Here<'a> {
    clone: CloneHere<'a>,
    checkout: &'a Checkout,
    runs_in: &'a Path,
    line: &'a Line,
    checked_out: Option<String>,
    branch: Option<String>,
    follows_a_fetch: bool,
    is_the_only_command: bool,
    is_where_the_session_is: bool,
    names_its_git_dir: bool,
    custom: &'a Custom,
}

pub fn judged(
    calls: &[&RanIn],
    commands: usize,
    session_is_in: &Path,
    custom: &Custom,
) -> anyhow::Result<Option<Advice>> {
    let mut lines: BTreeMap<PathBuf, Option<Line>> = BTreeMap::new();
    let mut follows_a_fetch = false;
    for found in calls {
        let ran = &found.ran;
        if let Some(runs_in) = &found.folder
            && let Some(GitCall {
                checkout: Some(checkout),
                does,
                ..
            }) = what_git_would_do(ran, runs_in)?
        {
            let line = lines
                .entry(checkout.git_dir.clone())
                .or_insert_with(|| Some(Line::default()));
            if let Some(known) = line {
                let clone = CloneHere {
                    folder: &checkout.git_dir,
                };
                let checked_out = branch_of(&clone)?;
                let next = known.after(ran, &does, &clone, checked_out.as_deref())?;
                let rewriting = Rewriting::of(&ran.args).filter(|rewriting| {
                    does != Does::OnlyReads || matches!(rewriting, Rewriting::Rebase(_))
                });
                let is_rebasing = REBASES_UNDER_WAY
                    .iter()
                    .any(|file| checkout.git_dir.join(file).exists());
                if let Some(rewriting) = rewriting
                    && !is_rebasing
                {
                    let top = checkout.work_tree.as_ref().unwrap_or(&checkout.git_dir);
                    let here = Here {
                        clone,
                        checkout: &checkout,
                        runs_in,
                        line: known,
                        branch: known.switched_to.clone().or_else(|| checked_out.clone()),
                        checked_out,
                        follows_a_fetch,
                        is_the_only_command: commands == 1,
                        is_where_the_session_is: is_inside(session_is_in, top),
                        names_its_git_dir: names_its_git_dir(&ran.args),
                        custom,
                    };
                    if let Some(advice) = here.judged(ran, &rewriting, &does)? {
                        return Ok(Some(advice));
                    }
                }
                *line = next;
            }
        }
        follows_a_fetch |= Fetch::of(&ran.args).is_some();
    }
    Ok(None)
}

fn names_its_git_dir(git_arguments: &[String]) -> bool {
    git_arguments[..subcommand_at(git_arguments)]
        .iter()
        .any(|word| {
            NAMES_THE_CHECKOUT
                .iter()
                .any(|name| word.split('=').next() == Some(name))
        })
}

fn subcommand_at(git_arguments: &[String]) -> usize {
    subcommand(git_arguments).map_or(0, |(_, after)| git_arguments.len() - after.len() - 1)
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

    fn head(&self) -> &str {
        self.line.switched_to.as_deref().unwrap_or(HEAD)
    }

    fn start(&self, revision: &str) -> anyhow::Result<Start> {
        let branch = self.branch.as_deref();
        self.line.start(revision, branch, self.head(), &self.clone)
    }

    fn commits(&self, range: &[&str]) -> anyhow::Result<Vec<String>> {
        self.clone
            .lines(&[&["rev-list"], range, &[ENDS_THE_REVISIONS]].concat())
    }

    fn held(&self, range: &[&str], by: &[&str]) -> anyhow::Result<Vec<String>> {
        let not_held = self.commits(&[range, &["--not"], by].concat())?;
        let every = self.commits(range)?.into_iter();
        Ok(every.filter(|id| !not_held.contains(id)).collect())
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
        if self.names_its_git_dir {
            words.push(format!("--git-dir={}", self.checkout.git_dir.display()));
            if let Some(tree) = &self.checkout.work_tree {
                words.push(format!("--work-tree={}", tree.display()));
            }
        } else if !self.is_where_the_session_is {
            let top = self.checkout.work_tree.as_ref();
            let top = top.unwrap_or(&self.checkout.git_dir);
            words.extend([String::from("-C"), top.display().to_string()]);
        }
        words.extend(does.iter().map(|word| (*word).to_owned()));
        shell_join(&words)
    }

    fn git_on(&self, branch: Option<&str>, does: &[&str]) -> anyhow::Result<String> {
        let command = self.git(does);
        let elsewhere = branch
            .map(short)
            .filter(|branch| Some(*branch) != self.checked_out.as_deref());
        let Some(branch) = elsewhere else {
            return Ok(command);
        };
        let is_a_branch = self.clone.commit(&format!("{BRANCHES}{branch}"))?.is_some();
        let switch = if is_a_branch { "switch" } else { "checkout" };
        Ok(format!("{} && {command}", self.git(&[switch, branch])))
    }

    fn git_there(&self, does: &[&str]) -> anyhow::Result<String> {
        self.git_on(self.line.switched_to.as_deref(), does)
    }

    fn amend(&self, does: &Does) -> anyhow::Result<Option<Advice>> {
        let tip = if self.line.tip_is_new() {
            None
        } else {
            self.clone.commit(self.head())?
        };
        let pushed = match &tip {
            Some(tip) => self.held(&["--max-count=1", tip], &[EVERY_REMOTE])?,
            None => Vec::new(),
        };
        let Some(id) = pushed.first() else {
            let is_pushed_first = self.line.tip_was_just_pushed();
            return Ok(is_pushed_first.then(|| pushes_first("amend")));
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
                self.git_there(&["commit", &format!("--fixup={id}")])?
            )
        } else {
            format!(
                "Make a new commit: the same command without `--amend` and `--no-edit`, with a message of its own, as in `{}`.",
                self.git_there(&["commit", "-m", A_NEW_MESSAGE])?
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
        let named = rebase.names_a_branch();
        let is_of_another = named.is_some_and(|named| Some(short(named)) != self.branch.as_deref());
        let on = named.or(self.line.switched_to.as_deref());
        let Some(tip) = self.clone.commit(named.unwrap_or(self.head()))? else {
            return Ok(None);
        };
        if rebase.from_the_root {
            let copied = Copied {
                pushed: self.held(&[&tip], &[EVERY_REMOTE])?,
                every: self.commits(&[&tip])?,
            };
            return self.copies(&copied, on, None, !is_of_another);
        }
        let start = |revision: &str| {
            if !is_of_another {
                return self.start(revision);
            }
            let head = match &self.branch {
                Some(branch) => branch.clone(),
                None => self.clone.commit(HEAD)?.unwrap_or_default(),
            };
            let branch = self.branch.as_deref();
            self.line
                .start_for_another_branch(revision, branch, &head, &self.clone)
        };
        let given = rebase.operands.first().map_or(UPSTREAM, String::as_str);
        let base = match start(given)? {
            Start::Here(base) => base,
            Start::AmongPushedNewCommits => return Ok(Some(pushes_first("rebase"))),
            Start::AboveWhatIsPushed => return Ok(None),
        };
        let mut args = ran.args.clone();
        let at = subcommand_at(&args) + 1;
        for arg in &mut args[at..] {
            if arg == given {
                arg.clone_from(&base);
            }
        }
        if named.is_none()
            && let Some(branch) = &self.line.switched_to
        {
            if rebase.operands.is_empty() {
                args.push(base.clone());
            }
            args.push(branch.clone());
        }
        if self.follows_a_fetch {
            args.insert(at, ALSO_WHEN_NOTHING_MOVED.to_owned());
        }
        let Some(copied) = self.copied_by(args)? else {
            return Ok(None);
        };
        let onto = match &rebase.onto {
            Some(onto) => start(onto)?,
            None => Start::Here(base),
        };
        let merge = match onto {
            Start::Here(onto) if self.follows_a_fetch || !self.has_all_of(&onto, &tip)? => {
                let is_the_upstream = rebase.onto.is_none() && rebase.operands.is_empty();
                let merge = ["merge", &onto];
                let words = if is_the_upstream { 1 } else { 2 };
                Some(self.git_on(on, &merge[..words])?)
            }
            _ => None,
        };
        self.copies(&copied, on, merge, !is_of_another)
    }

    fn has_all_of(&self, base: &str, tip: &str) -> anyhow::Result<bool> {
        let (Some(base), Some(tip)) = (self.clone.commit(base)?, self.clone.commit(tip)?) else {
            return Ok(false);
        };
        let asked = ["merge-base", "--is-ancestor", &base, &tip];
        let answer = self.clone.git(&asked).bytes_or_none_at_exit_1()?;
        Ok(answer.is_some())
    }

    fn copied_by(&self, args: Vec<String>) -> anyhow::Result<Option<Copied>> {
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
        }) = what_git_would_do(&ran, self.runs_in)?
        else {
            return Ok(None);
        };
        let commits = acts.into_iter().find_map(|act| match act {
            Act::Rewrites { commits }
            | Act::MovesBranch {
                leaves: commits, ..
            } => Some(commits),
            _ => None,
        });
        let Some(commits) = commits else {
            return Ok(None);
        };
        let pushed = commits
            .iter()
            .filter(|commit| commit.on_a_remote)
            .map(|commit| commit.id.clone())
            .collect();
        Ok(Some(Copied {
            every: commits.into_iter().map(|commit| commit.id).collect(),
            pushed,
        }))
    }

    fn pushes_any_first(&self, present: &[String]) -> bool {
        self.line.pushes_new_commits() || (self.line.pushes() && !present.is_empty())
    }

    fn copies(
        &self,
        Copied { every, pushed }: &Copied,
        on: Option<&str>,
        merge: Option<String>,
        is_of_this_line: bool,
    ) -> anyhow::Result<Option<Advice>> {
        let Some(newest) = pushed.first() else {
            let is_pushed_first = is_of_this_line && self.pushes_any_first(every);
            return Ok(is_pushed_first.then(|| pushes_first("rebase")));
        };
        let instead = if let Some(merge) = merge {
            format!(
                "On the branch itself, bring in what the base has with a merge: `{merge}`. It needs no force afterwards."
            )
        } else if pushed.len() < every.len() {
            format!(
                "Leave the pushed commits as they are and correct them with a new commit on top. The commits that no remote has may still be rewritten, as in `{}`.",
                self.git_on(on, &["rebase", "-i", newest])?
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
            [] | [_] => self.start(UPSTREAM)?,
            [remote, refspec] => {
                let from = refspec.trim_start_matches('+');
                let from = from.split_once(':').map_or(from, |(from, _)| from);
                let full_name = format!("{BRANCHES}{}", short(from));
                match self.clone.tracked(remote, &full_name)? {
                    Some(tracked) => self.start(&tracked.full_name)?,
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        let Start::Here(base) = base else {
            return Ok(None);
        };
        let mut args = pull.before.to_vec();
        args.extend(["rebase", ALSO_WHEN_NOTHING_MOVED, &base].map(str::to_owned));
        args.extend(self.line.switched_to.clone());
        let Some(copied) = self.copied_by(args)? else {
            return Ok(None);
        };
        let merge = self.git_there(&[&["pull", "--no-rebase"], &operands[..]].concat())?;
        let on = self.line.switched_to.as_deref();
        self.copies(&copied, on, Some(merge), true)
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
        let to = match self.start(&reset.to)? {
            Start::Here(to) => to,
            Start::AmongPushedNewCommits => return Ok(Some(pushes_first("reset"))),
            Start::AboveWhatIsPushed => return Ok(None),
        };
        let (Some(target), Some(tip)) = (self.clone.commit(&to)?, self.clone.commit(self.head())?)
        else {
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
        let every = self.commits(&[&range])?;
        let Some(newest) = pushed.first() else {
            let is_pushed_first = self.pushes_any_first(&every);
            return Ok(is_pushed_first.then(|| pushes_first("reset")));
        };
        let merges = self.commits(&["--max-count=1", "--merges", &range])?;
        let mut instead = String::from("Leave them on the branch and commit on top of them.");
        if merges.is_empty() {
            instead.push_str(&format!(
                " To take back what they did, `{}` makes commits that undo them.",
                self.git_there(&["revert", "--no-edit", &format!("{to}..{HEAD}")])?
            ));
        }
        if pushed.len() < every.len() && !self.line.tip_is_new() {
            let mode = format!("--{}", reset.mode.unwrap_or("mixed"));
            instead.push_str(&format!(
                " To take off only the commits that were not pushed, `{}`.",
                self.git_there(&["reset", &mode, newest])?
            ));
        }
        instead.push_str(&format!(
            " To start over from {to}, make a new branch there: `{}`.",
            self.git(&["switch", "-c", A_NEW_BRANCH, &to])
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

fn pushes_first(rewrite: &str) -> Advice {
    Advice {
        reason: format!(
            "This {rewrite} would replace commits that the same call pushes before it. Pushing the result would need force, which can drop what others built on them."
        ),
        instead: format!(
            "Nothing of this call has run. Do the {rewrite} first, and push once the commits are as they should be."
        ),
    }
}

impl Rebase {
    fn names_a_branch(&self) -> Option<&str> {
        let at = usize::from(!self.from_the_root);
        let named = self.operands.get(at).map(String::as_str);
        named.filter(|name| ![HEAD, SHORT_FOR_HEAD].contains(name))
    }
}
