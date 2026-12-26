use std::collections::BTreeSet;
use std::path::Path;

use wf::report::shell::git::{Act, Does, Push, RefChange};

use super::added_lines::{AS_THIS_READS_IT, AddedLines, MARKS_A_COMMIT};
use super::before::{At, setting};
use super::flags::Flags;
use super::tree::{BRANCHES, Content, HEAD, Stand, Tree, is_head, parents_of};
use super::{Place, Sending};
use crate::git::{Git, HowFar};

const TAGS: &str = "refs/tags/";
const URLS_OF_REMOTES: &str = r"^remote\..*\.url$";
const PUSHES: Flags = Flags {
    text: &["--repo"],
    file: &[],
    other_with_a_value: &[
        "-o",
        "--push-option",
        "--receive-pack",
        "--exec",
        "--recurse-submodules",
    ],
};
const EVERY_BRANCH: [&str; 3] = ["--all", "--branches", "--mirror"];

impl Sending<'_> {
    pub(super) fn push(&mut self, at: &At<'_>, does: Does, tree: &Tree) -> anyhow::Result<()> {
        let pushes: Vec<Push> = match does {
            Does::OnlyReads => return Ok(()),
            Does::Acts(acts) => acts
                .into_iter()
                .filter_map(|act| match act {
                    Act::Pushes(push) => Some(push),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        self.tells_the_names(at, &pushes, tree);
        if pushes.is_empty() {
            self.leaves_out("what it pushes is known only when it runs, so only HEAD was read");
            return self.commits(tree, std::slice::from_ref(&tree.now), &Lacks::EveryRemote);
        }
        let read = PUSHES.read(at.args);
        let refspecs = read.operands.get(1..).unwrap_or_default();
        let sends_what_is_checked_out = refspecs.is_empty()
            && !read.has(&EVERY_BRANCH)
            && !read.has(&["--tags"])
            && tree.branch != tree.began_on;
        let names_no_remote = read.operands.is_empty() && read.texts.is_empty();
        for push in pushes {
            let sources: Vec<String> = push
                .refs
                .into_iter()
                .filter_map(|pushed| match pushed.change {
                    RefChange::Updates { from, .. } => Some(from),
                    _ => None,
                })
                .collect();
            if sources.is_empty() {
                continue;
            }
            let mut stands = stands_sent(tree, sources, refspecs, sends_what_is_checked_out)?;
            let remote = match &tree.branch {
                Some(branch) if names_no_remote && sends_what_is_checked_out => {
                    remote_of(&tree.top, branch)?
                }
                _ => push.remote,
            };
            if read.has(&EVERY_BRANCH) {
                stands.extend(tree.moved.values().cloned());
                stands.push(tree.now.clone());
            }
            let lacks = remote_at(&tree.top, &remote)?.map_or(Lacks::Nothing, Lacks::Remote);
            self.commits(tree, &stands, &lacks)?;
        }
        Ok(())
    }

    pub(super) fn tells_the_branch(&mut self, tree: &Tree) {
        if let Some(branch) = &tree.branch {
            self.tells(&Place::BranchName, branch);
        }
    }

    fn tells_the_names(&mut self, at: &At<'_>, pushes: &[Push], tree: &Tree) {
        let read = PUSHES.read(at.args);
        let refspecs = read.operands.get(1..).unwrap_or_default();
        let mut names: BTreeSet<String> = pushes
            .iter()
            .flat_map(|push| &push.refs)
            .filter(|pushed| matches!(pushed.change, RefChange::Updates { .. }))
            .map(|pushed| pushed.on_the_remote.clone())
            .collect();
        if !read.has(&["-d", "--delete"]) {
            names.extend(refspecs.iter().filter_map(|refspec| {
                let refspec = refspec.trim_start_matches('+');
                let (from, to) = refspec.split_once(':').unwrap_or((refspec, refspec));
                let is_a_name = !from.is_empty() && !to.is_empty() && !to.contains('*');
                (is_a_name && !is_head(to)).then(|| to.to_owned())
            }));
        }
        let sends_the_one_checked_out = refspecs.iter().any(|named| is_head(named))
            || (refspecs.is_empty() && !read.has(&["--tags"]));
        if sends_the_one_checked_out && names.is_empty() {
            self.tells_the_branch(tree);
        }
        for name in names {
            match name.strip_prefix(TAGS) {
                Some(tag) => self.tells(&Place::TagName, tag),
                None => {
                    let branch = name.strip_prefix(BRANCHES).unwrap_or(&name);
                    self.tells(&Place::BranchName, branch);
                }
            }
        }
    }

    fn commits(&mut self, tree: &Tree, stands: &[Stand], lacks: &Lacks) -> anyhow::Result<()> {
        let top = &tree.top;
        for stand in stands {
            for why in &stand.unread {
                self.leaves_out(why);
            }
            for from in &stand.pulled_from {
                let has_them = match lacks {
                    Lacks::Remote(name) => remote_at(top, from)?.as_ref() == Some(name),
                    Lacks::Nothing | Lacks::EveryRemote => false,
                };
                if !has_them {
                    self.leaves_out(&format!(
                        "what git pull brings from {from} is known only when it runs, and a push in a call of its own is read"
                    ));
                }
            }
            for change in &stand.made_of {
                let to = Content::Commit(change.to.clone());
                self.added(top, &change.from, &to, None, &|_| true)?;
            }
        }
        let on: BTreeSet<&str> = stands
            .iter()
            .flat_map(|stand| &stand.on)
            .map(String::as_str)
            .collect();
        self.log(top, &on, lacks, &|_| true)?;
        let picked: BTreeSet<&str> = stands
            .iter()
            .flat_map(|stand| &stand.picked)
            .map(String::as_str)
            .collect();
        self.log(top, &picked, lacks, &|commit| picked.contains(commit))
    }

    fn log(
        &mut self,
        top: &Path,
        sources: &BTreeSet<&str>,
        lacks: &Lacks,
        is_sent: &dyn Fn(&str) -> bool,
    ) -> anyhow::Result<()> {
        if sources.is_empty() {
            return Ok(());
        }
        let left_out = match lacks {
            Lacks::Nothing => None,
            Lacks::EveryRemote => Some(String::from("--remotes")),
            Lacks::Remote(name) => Some(format!("--remotes={name}")),
        };
        let mut revisions: Vec<&str> = sources.iter().copied().collect();
        if let Some(left_out) = &left_out {
            revisions.extend(["--not", left_out]);
        }
        self.log_of(top, &revisions, is_sent)
    }

    pub(super) fn log_of(
        &mut self,
        top: &Path,
        revisions: &[&str],
        is_sent: &dyn Fn(&str) -> bool,
    ) -> anyhow::Result<()> {
        let mut args = vec![
            "-c",
            "core.quotePath=false",
            "-c",
            "log.showRoot=true",
            "log",
            "--no-show-signature",
            "--no-notes",
            "--no-decorate",
            "--ignore-missing",
            "--cc",
            MARKS_A_COMMIT,
        ];
        args.extend(AS_THIS_READS_IT);
        args.extend(revisions);
        args.push("--");
        let mut lines = AddedLines::of(self.take, &|_| true, is_sent);
        let how_far =
            Git::new(top, &args).each_line(self.call.stops_by, |line| lines.line(line))?;
        lines.tell();
        let whole = lines.commits.saturating_sub(1);
        let not_shown = std::mem::take(&mut lines.not_shown);
        if how_far == HowFar::UntilTheTimeWasUp {
            self.leaves_out(&format!(
                "the time was up after the newest {whole} of the commits to read"
            ));
        }
        for (commit, path) in not_shown {
            if is_sent(&commit) {
                let parents = parents_of(top, &commit)?;
                let merge = Content::Commit(commit.clone());
                self.added(top, &parents, &merge, Some(&commit), &|file| file == path)?;
            }
        }
        Ok(())
    }
}

fn stands_sent(
    tree: &Tree,
    mut sources: Vec<String>,
    refspecs: &[String],
    sends_what_is_checked_out: bool,
) -> anyhow::Result<Vec<Stand>> {
    let began_on = tree
        .began_on
        .as_ref()
        .map(|branch| format!("{BRANCHES}{branch}"));
    let named: Vec<&str> = refspecs
        .iter()
        .map(|refspec| {
            let refspec = refspec.trim_start_matches('+');
            refspec.split(':').next().unwrap_or_default()
        })
        .collect();
    let names_head = named.iter().any(|named| is_head(named));
    let names_where_it_began = named.iter().any(|named| {
        began_on.as_deref() == Some(named) || (tree.began_on.as_deref() == Some(named))
    });
    let mut stands = Vec::new();
    if names_head || sends_what_is_checked_out {
        stands.push(tree.now.clone());
        sources.retain(|source| {
            source != HEAD && (names_where_it_began || Some(source) != began_on.as_ref())
        });
    }
    for source in sources {
        let stand = tree.stand_of(&source)?;
        stands.push(stand.unwrap_or_else(|| tree.now.clone()));
    }
    Ok(stands)
}

fn remote_of(top: &Path, branch: &str) -> anyhow::Result<String> {
    for key in [
        format!("branch.{branch}.pushRemote"),
        String::from("remote.pushDefault"),
        format!("branch.{branch}.remote"),
    ] {
        if let Some(remote) = setting(top, &key)? {
            return Ok(remote);
        }
    }
    let remotes = Git::new(top, &["remote"]).text()?;
    let mut remotes = remotes.lines();
    Ok(match (remotes.next(), remotes.next()) {
        (Some(only), None) => only.to_owned(),
        _ => String::from("origin"),
    })
}

enum Lacks {
    Nothing,
    EveryRemote,
    Remote(String),
}

pub(super) fn remote_at(top: &Path, named: &str) -> anyhow::Result<Option<String>> {
    let urls = Git::new(top, &["config", "--get-regexp", URLS_OF_REMOTES])
        .bytes_or_none_at_exit_1()?
        .unwrap_or_default();
    let urls = String::from_utf8_lossy(&urls);
    let remotes = urls.lines().filter_map(|line| {
        let (key, url) = line.split_once(' ')?;
        let name = key.strip_prefix("remote.")?.strip_suffix(".url")?;
        Some((name, url))
    });
    let mut remotes = remotes.filter(|(name, url)| *name == named || *url == named);
    Ok(remotes.next().map(|(name, _)| name.to_owned()))
}
