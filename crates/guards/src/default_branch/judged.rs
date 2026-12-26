use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use globset::GlobMatcher;
use wf::guard::{Advice, GitAct, InGit, RefSent};
use wf::report::shell::git::{
    Act, Does, Force, GitCall, Push, PushedRef, RefChange, what_git_would_do,
};
use wf::report::shell::{Place, RanIn};
use wf::shell_join;

use super::HeldBranches;
use super::moves::{may_leave_the_branch, starts_at};
use crate::forced_push::clone::{BRANCHES, CloneHere, DefaultOf, REMOTE_BRANCHES};
use crate::generated::matcher;
use crate::git::{Git, fields, git_folder_of, path_of};
use crate::git_words::subcommand;

const GIT: &str = "git";
const HEAD: &str = "HEAD";
const NAMES_THE_HEAD: [&str; 2] = [HEAD, "@"];
const SWITCHES: [&str; 2] = ["switch", "checkout"];
const THE_ONE_BEFORE: &str = "-";
const DETACHES: [&str; 2] = ["--detach", "-d"];
const NEW_BRANCH: &str = "NAME";
const ENDS_THE_FLAGS: &str = "--";
const ENDS_IT_WITHOUT_A_COMMIT: [&str; 2] = ["--abort", "--quit"];
const COMMITS_NOTHING: &str = "--no-commit";
const COMMITS_NOTHING_SHORT: char = 'n';
const TAKES_A_VALUE_WHEN_IT_PICKS: [char; 3] = ['m', 'S', 'X'];
const SQUASHES: &str = "--squash";
const ONLY_FORWARD: &str = "--ff-only";
const THE_UPSTREAM: &str = "@{upstream}";
const PUSHES_MANY: [&str; 4] = ["--all", "--branches", "--mirror", ":"];
const IS_UNDER_WAY: [(&str, &str); 3] = [
    ("MERGE_HEAD", "merge"),
    ("CHERRY_PICK_HEAD", "cherry-pick"),
    ("REVERT_HEAD", "revert"),
];
const LEAVES_WHAT_IS_STAGED: [&str; 4] = ["config", "fetch", "pull", "remote"];

pub struct Rules {
    held: Vec<GlobMatcher>,
    committed_directly: Vec<GlobMatcher>,
}

impl Rules {
    pub fn of<H: HeldBranches>() -> anyhow::Result<Rules> {
        let all = |globs: &[&str]| -> anyhow::Result<Vec<GlobMatcher>> {
            globs.iter().map(|glob| matcher(glob)).collect()
        };
        Ok(Rules {
            held: all(H::BESIDE_THE_DEFAULT)?,
            committed_directly: all(H::COMMITTED_DIRECTLY)?,
        })
    }

    fn lets_be_committed<'p>(&self, files: impl IntoIterator<Item = &'p PathBuf>) -> bool {
        let mut files = files.into_iter().peekable();
        files.peek().is_some()
            && files.all(|file| {
                self.committed_directly
                    .iter()
                    .any(|glob| glob.is_match(file))
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MadeInThisCall {
    Nothing,
    OnlyWhatMayGoDirectly,
    Commits,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Adds {
    Rewrites,
    SinceWhatIsTracked,
    Since { there: String, source: String },
}

impl Adds {
    fn by(sent: &RefSent, clone: &CloneHere<'_>) -> anyhow::Result<Adds> {
        let (Some(there), Some(source)) = (&sent.remote, &sent.local) else {
            return Ok(Adds::SinceWhatIsTracked);
        };
        let drops_commits = clone.commit(there)?.is_none()
            || !clone
                .commits(there, std::slice::from_ref(source))?
                .is_empty();
        Ok(if drops_commits {
            Adds::Rewrites
        } else {
            Adds::Since {
                there: there.clone(),
                source: source.clone(),
            }
        })
    }
}

#[derive(Debug, Clone, Default)]
struct Head {
    branch: Option<String>,
    starts_at: Option<String>,
}

struct Followed<'a> {
    rules: &'a Rules,
    top: PathBuf,
    git_dir: PathBuf,
    is_where_the_session_is: bool,
    defaults: Vec<DefaultOf>,
    remotes: Vec<String>,
    found_on: Option<String>,
    on: Head,
    left: Head,
    has_switched: bool,
    staged: BTreeSet<PathBuf>,
    staged_is_known: bool,
    made: MadeInThisCall,
}

pub fn judged(
    calls: &[RanIn],
    session_is_in: &Path,
    written: &[&Path],
    rules: &Rules,
) -> anyhow::Result<Option<Advice>> {
    let mut checkouts: BTreeMap<PathBuf, Followed<'_>> = BTreeMap::new();
    for found in calls {
        let ran = &found.ran;
        if ran.program != GIT || found.place != Place::ThisMachine {
            continue;
        }
        let (Some(folder), Some((name, args))) = (&found.folder, subcommand(&ran.args)) else {
            continue;
        };
        let Some(GitCall {
            checkout: Some(checkout),
            does,
            ..
        }) = what_git_would_do(ran, folder)?
        else {
            continue;
        };
        let git_dir = checkout.git_dir;
        if !checkouts.contains_key(&git_dir) {
            let top = checkout.work_tree.unwrap_or_else(|| git_dir.clone());
            let followed = Followed::from_now(rules, top, git_dir.clone(), session_is_in, written)?;
            checkouts.insert(git_dir.clone(), followed);
        }
        let Some(checkout) = checkouts.get_mut(&git_dir) else {
            continue;
        };
        if let Some(advice) = checkout.runs(name, args, &does)? {
            return Ok(Some(advice));
        }
    }
    Ok(None)
}

pub fn judged_in_git(in_git: &InGit, rules: &Rules) -> anyhow::Result<Option<Advice>> {
    let top = in_git.folder.clone();
    let git_dir = git_folder_of(&top, "--git-dir")?;
    let here = Followed::from_now(rules, top.clone(), git_dir, &top, &[])?;
    match &in_git.act {
        GitAct::Commit { index } => {
            let held = here
                .on
                .branch
                .as_deref()
                .and_then(|branch| Some((here.held_as(branch, None)?, branch)));
            let Some((held_as, branch)) = held else {
                return Ok(None);
            };
            let mut staged = Git::new(
                &top,
                &[
                    "diff",
                    "--cached",
                    "--name-only",
                    "--no-renames",
                    "--no-relative",
                    "-z",
                ],
            );
            if let Some(index) = index {
                staged = staged.env("GIT_INDEX_FILE", index);
            }
            let staged: Vec<PathBuf> = fields(&staged.bytes()?).map(path_of).collect();
            Ok((!rules.lets_be_committed(&staged))
                .then(|| here.would_land_on(&held_as, branch, "commit")))
        }
        GitAct::Push { remote, refs } => {
            let clone = here.clone_here();
            let remotes = clone.remotes_of(&here.remotes, remote)?;
            for sent in refs {
                let from = sent.local.as_ref().map(|_| sent.local_name.as_str());
                let advice = here.writes(
                    (remotes.as_slice(), remote.as_str()),
                    &sent.remote_name,
                    from,
                    &Adds::by(sent, &clone)?,
                )?;
                if advice.is_some() {
                    return Ok(advice);
                }
            }
            Ok(None)
        }
    }
}

pub fn makes_a_commit(name: &str, args: &[String]) -> bool {
    let words = || before_the_dashes(args);
    let asks_for_help = words().next() == Some("--help") || words().eq(["-h"]);
    if asks_for_help || words().any(|word| ENDS_IT_WITHOUT_A_COMMIT.contains(&word)) {
        return false;
    }
    match name {
        "commit" => true,
        "merge" => !words().any(|word| word == SQUASHES),
        "cherry-pick" | "revert" => {
            !words().any(|word| word == COMMITS_NOTHING || has_the_letter_for_no_commit(word))
        }
        _ => false,
    }
}

pub fn before_the_dashes(args: &[String]) -> impl Iterator<Item = &str> {
    args.iter()
        .map(String::as_str)
        .take_while(|arg| *arg != ENDS_THE_FLAGS)
}

fn has_the_letter_for_no_commit(word: &str) -> bool {
    word.strip_prefix('-')
        .filter(|letters| !letters.starts_with('-'))
        .and_then(|letters| letters.split(TAKES_A_VALUE_WHEN_IT_PICKS).next())
        .is_some_and(|letters| letters.contains(COMMITS_NOTHING_SHORT))
}

fn is_inside(folder: &Path, top: &Path) -> bool {
    match (folder.canonicalize(), top.canonicalize()) {
        (Ok(folder), Ok(top)) => folder.starts_with(top),
        _ => false,
    }
}

fn names_the_branch(args: &[String], branch: &str) -> bool {
    let is_it = |side: &str| {
        let named = side.strip_prefix("refs/").unwrap_or(side);
        side == branch || named.strip_prefix("heads/") == Some(branch)
    };
    args.iter()
        .any(|arg| arg.trim_start_matches('+').split(':').any(is_it))
}

impl Followed<'_> {
    fn from_now<'a>(
        rules: &'a Rules,
        top: PathBuf,
        git_dir: PathBuf,
        session_is_in: &Path,
        written: &[&Path],
    ) -> anyhow::Result<Followed<'a>> {
        let clone = CloneHere { folder: &top };
        let (defaults, remotes) = (clone.default_of_each_remote()?, clone.remotes()?);
        let found_on = clone.branch()?;
        let real_top = top.canonicalize()?;
        Ok(Followed {
            rules,
            is_where_the_session_is: is_inside(session_is_in, &top),
            defaults,
            remotes,
            on: Head {
                branch: found_on.clone(),
                starts_at: None,
            },
            found_on,
            left: Head::default(),
            has_switched: false,
            staged: written
                .iter()
                .filter_map(|file| file.strip_prefix(&real_top).ok())
                .map(Path::to_path_buf)
                .collect(),
            staged_is_known: true,
            made: MadeInThisCall::Nothing,
            top,
            git_dir,
        })
    }

    fn clone_here(&self) -> CloneHere<'_> {
        CloneHere { folder: &self.top }
    }

    fn runs(&mut self, name: &str, args: &[String], does: &Does) -> anyhow::Result<Option<Advice>> {
        if *does == Does::OnlyReads {
            return Ok(None);
        }
        if makes_a_commit(name, args) {
            return Ok(self.commits(name, args, does));
        }
        let goes_back = SWITCHES.contains(&name)
            && self.has_switched
            && before_the_dashes(args).any(|word| word == THE_ONE_BEFORE);
        if goes_back {
            self.switches(self.left.clone());
            return Ok(None);
        }
        let acts = match does {
            Does::Acts(acts) => acts.as_slice(),
            _ => {
                let on = self.on.branch.as_deref();
                if may_leave_the_branch(&self.clone_here(), on, name, args)? {
                    self.switches(Head {
                        branch: None,
                        ..self.on.clone()
                    });
                }
                self.staged_is_known &= LEAVES_WHAT_IS_STAGED.contains(&name);
                return Ok(None);
            }
        };
        for act in acts {
            match act {
                Act::Pushes(push) => {
                    if let Some(advice) = self.pushes(push, args)? {
                        return Ok(Some(advice));
                    }
                }
                Act::Switches { to } => self.switches_to(to, name, args)?,
                Act::Stages { files, .. } => self.staged.extend(files.iter().cloned()),
                _ => self.staged_is_known = false,
            }
        }
        Ok(None)
    }

    fn switches(&mut self, to: Head) {
        self.left = std::mem::replace(&mut self.on, to);
        self.has_switched = true;
    }

    fn switches_to(&mut self, to: &str, name: &str, args: &[String]) -> anyhow::Result<()> {
        let detaches = before_the_dashes(args).any(|word| DETACHES.contains(&word));
        if detaches || !NAMES_THE_HEAD.contains(&to) {
            let before = self.on.starts_at.as_deref();
            let starts_at = starts_at(&self.clone_here(), before, to, name, args)?;
            self.switches(Head {
                branch: (!detaches).then(|| to.to_owned()),
                starts_at,
            });
        }
        Ok(())
    }

    fn held_as(&self, branch: &str, among: Option<&[String]>) -> Option<String> {
        let default = self.defaults.iter().find(|default| {
            default.branch == branch
                && among.is_none_or(|remotes| remotes.contains(&default.remote))
        });
        if let Some(DefaultOf { remote, .. }) = default {
            return Some(format!("{branch}, the default branch of {remote}"));
        }
        let is_named = self.rules.held.iter().any(|glob| glob.is_match(branch));
        (is_named && !self.remotes.is_empty())
            .then(|| format!("{branch}, which this project holds like its default branch"))
    }

    fn commits(&mut self, name: &str, args: &[String], does: &Does) -> Option<Advice> {
        let held = self
            .on
            .branch
            .clone()
            .and_then(|branch| Some((self.held_as(&branch, None)?, branch)));
        let Some((held_as, branch)) = held else {
            self.made = MadeInThisCall::Commits;
            return None;
        };
        if name == "merge" && self.only_catches_up(&branch, args) {
            return None;
        }
        if self.may_go_directly(does) {
            if self.made == MadeInThisCall::Nothing {
                self.made = MadeInThisCall::OnlyWhatMayGoDirectly;
            }
            return None;
        }
        Some(self.would_land_on(&held_as, &branch, name))
    }

    fn would_land_on(&self, held_as: &str, branch: &str, name: &str) -> Advice {
        Advice {
            reason: format!(
                "This git {name} would land on {held_as}, and this project takes changes there only by pull request."
            ),
            instead: self.how_to_make_a_branch(branch),
        }
    }

    fn may_go_directly(&self, does: &Does) -> bool {
        let Does::Acts(acts) = does else {
            return false;
        };
        let mut files = self.staged.clone();
        for act in acts {
            match act {
                Act::Commits { files: more, .. } => files.extend(more.iter().cloned()),
                _ => return false,
            }
        }
        self.staged_is_known && self.rules.lets_be_committed(&files)
    }

    fn only_catches_up(&self, branch: &str, args: &[String]) -> bool {
        let is_of_the_same_name = |revision: &str| {
            self.clone_here()
                .ref_called(revision)
                .ok()
                .flatten()
                .is_some_and(|full| {
                    full.strip_prefix(REMOTE_BRANCHES)
                        .and_then(|tracked| tracked.split_once('/'))
                        .is_some_and(|(_, tracked)| tracked == branch)
                })
        };
        let mut merged = args
            .iter()
            .map(String::as_str)
            .filter(|arg| !arg.starts_with('-'))
            .peekable();
        before_the_dashes(args).any(|word| word == ONLY_FORWARD)
            && match merged.peek() {
                None => is_of_the_same_name(THE_UPSTREAM),
                Some(_) => merged.all(is_of_the_same_name),
            }
    }

    fn how_to_make_a_branch(&self, held: &str) -> String {
        if self.found_on.as_deref() != Some(held) {
            let mut command = vec!["switch", "-c", NEW_BRANCH];
            command.extend(self.on.starts_at.as_deref());
            return format!(
                "In place of the switch to {held}, make a branch from the same place, which takes the uncommitted changes along: `{}`. {}",
                self.git(&command),
                "Commit there, and open a pull request from it."
            );
        }
        let under_way = IS_UNDER_WAY
            .into_iter()
            .find(|(file, _)| self.git_dir.join(file).exists());
        let (command, note) = match under_way {
            Some((_, what)) => (
                format!(
                    "{} && {}",
                    self.git(&["branch", NEW_BRANCH]),
                    self.git(&["symbolic-ref", HEAD, &format!("{BRANCHES}{NEW_BRANCH}")])
                ),
                format!(" It keeps the {what} under way, during which git switch refuses."),
            ),
            None => (self.git(&["switch", "-c", NEW_BRANCH]), String::new()),
        };
        format!(
            "Make a branch first, which takes the uncommitted changes along: `{command}`.{note} Then run the same call again, and open a pull request from that branch."
        )
    }

    fn git(&self, does: &[&str]) -> String {
        let mut words = vec![GIT.to_owned()];
        if !self.is_where_the_session_is {
            words.extend([String::from("-C"), self.top.display().to_string()]);
        }
        words.extend(does.iter().map(|word| (*word).to_owned()));
        shell_join(&words)
    }

    fn after_the_switches(&self, pushed: &PushedRef, args: &[String]) -> Option<PushedRef> {
        let RefChange::Updates { from, force } = &pushed.change else {
            return Some(pushed.clone());
        };
        let found_on = self
            .found_on
            .as_deref()
            .filter(|branch| from.strip_prefix(BRANCHES) == Some(*branch));
        let pushes_many = args
            .iter()
            .any(|arg| PUSHES_MANY.contains(&arg.as_str()) || arg.contains('*'));
        let goes_by_the_head = self.has_switched
            && !pushes_many
            && found_on.is_some_and(|branch| {
                pushed.on_the_remote != *from || !names_the_branch(args, branch)
            });
        if !goes_by_the_head {
            return Some(pushed.clone());
        }
        let now = self.on.branch.as_ref().map(|on| format!("{BRANCHES}{on}"));
        let mut moved = pushed.clone();
        if pushed.on_the_remote == *from {
            moved.on_the_remote.clone_from(now.as_ref()?);
        }
        moved.change = RefChange::Updates {
            from: now.unwrap_or_else(|| HEAD.to_owned()),
            force: *force,
        };
        Some(moved)
    }

    fn pushes(&self, push: &Push, args: &[String]) -> anyhow::Result<Option<Advice>> {
        let remotes = self.clone_here().remotes_of(&self.remotes, &push.remote)?;
        for pushed in &push.refs {
            let Some(pushed) = self.after_the_switches(pushed, args) else {
                continue;
            };
            let (from, adds) = match &pushed.change {
                RefChange::Updates { from, force } if *force != Force::No => {
                    (Some(from.as_str()), Adds::Rewrites)
                }
                RefChange::Updates { from, .. } => (Some(from.as_str()), Adds::SinceWhatIsTracked),
                _ => (None, Adds::SinceWhatIsTracked),
            };
            let to = (remotes.as_slice(), push.remote.as_str());
            let advice = self.writes(to, &pushed.on_the_remote, from, &adds)?;
            if advice.is_some() {
                return Ok(advice);
            }
        }
        Ok(None)
    }

    fn writes(
        &self,
        (remotes, named): (&[String], &str),
        on_the_remote: &str,
        from: Option<&str>,
        adds: &Adds,
    ) -> anyhow::Result<Option<Advice>> {
        let remote = remotes.first().map_or(named, String::as_str);
        let held_as = on_the_remote
            .strip_prefix(BRANCHES)
            .and_then(|branch| self.held_as(branch, Some(remotes)));
        let Some(held_as) = held_as else {
            return Ok(None);
        };
        let Some(from) = from else {
            return Ok(Some(Advice {
                reason: format!("This push would delete {held_as}."),
                instead: String::from(
                    "Leave it there. To take a change out of it, open a pull request that reverts the change.",
                ),
            }));
        };
        if self.pushes_only_what_may_go_directly(remote, on_the_remote, from, adds)? {
            return Ok(None);
        }
        Ok(Some(Advice {
            reason: format!(
                "This push would write to {held_as}, and this project takes changes there only by pull request."
            ),
            instead: self.how_to_push_a_branch(remote, from)?,
        }))
    }

    fn pushes_only_what_may_go_directly(
        &self,
        remote: &str,
        on_the_remote: &str,
        from: &str,
        adds: &Adds,
    ) -> anyhow::Result<bool> {
        if self.rules.committed_directly.is_empty() || self.made == MadeInThisCall::Commits {
            return Ok(false);
        }
        let clone = self.clone_here();
        let (there, source) = match adds {
            Adds::Rewrites => return Ok(false),
            Adds::Since { there, source } => (there.clone(), source.clone()),
            Adds::SinceWhatIsTracked => {
                let tracked = clone.tracked(remote, on_the_remote)?;
                let (Some(tracked), Some(source)) = (tracked, clone.commit(from)?) else {
                    return Ok(false);
                };
                (tracked.tip, source)
            }
        };
        let files = clone.files_changed_between(&there, &source)?;
        Ok(if files.is_empty() {
            self.made == MadeInThisCall::OnlyWhatMayGoDirectly
        } else {
            self.rules.lets_be_committed(&files)
        })
    }

    fn how_to_push_a_branch(&self, remote: &str, from: &str) -> anyhow::Result<String> {
        let source = from.strip_prefix(BRANCHES).unwrap_or(from);
        let is_held = self.held_as(source, None).is_some();
        if from.starts_with(BRANCHES) && !is_held {
            return Ok(format!(
                "Push the branch itself, `{}`, and open a pull request from it.",
                self.git(&["push", "-u", remote, source])
            ));
        }
        let is_made_by_this_call = is_held
            && self.on.branch.as_deref() == Some(source)
            && self.clone_here().commit(from)?.is_none();
        if is_made_by_this_call {
            return Ok(self.how_to_make_a_branch(source));
        }
        Ok(format!(
            "Push the same commits to a branch of their own, `{}`, and open a pull request from it.",
            self.git(&["push", remote, &format!("{source}:{BRANCHES}{NEW_BRANCH}")])
        ))
    }
}
