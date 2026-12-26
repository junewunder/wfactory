use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::branch_watch::{Event as Change, State};
use serde::{Deserialize, Serialize};

use super::kept::KeptForSession;
use super::{Answer, Event, Moment, StartedBy, is_of_a_session_wf_started};
use crate::branch_fetch::{Fetched, Fetches};
use crate::first_look::work_tree::WorkTree;
use crate::hand::DefaultBranch;
use crate::start::{Start, on_one_line};

pub const BRANCH_NEWS: &str = "branch news";
const DIR: &str = "branch-watch";
const LONGEST_START_OF_A_FETCH: Duration = Duration::from_millis(900);
const LEFT_TO_ANSWER: Duration = Duration::from_millis(50);
const COMMITS_NAMED: usize = 8;
const FILES_NAMED: usize = 3;
const LONGEST_SUBJECT: usize = 72;
const BEGINS_A_COMMIT: char = '\u{1}';
const ONE_COMMIT: &str = "--format=%x01%H%x09%h%x09%s";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Watch {
    state: String,
    started_from: Option<String>,
    looked_at: Option<String>,
    named: BTreeSet<String>,
}

#[derive(Debug)]
pub struct Work {
    tree: WorkTree,
    branch: DefaultBranch,
    fetches: Fetches,
    every: SignedDuration,
    begins: bool,
    looks: bool,
    is_due: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Commit {
    id: String,
    short: String,
    subject: String,
    files: Vec<String>,
}

struct Moved {
    commits: usize,
    touching: Vec<Commit>,
}

pub fn work_at(
    event: &Event,
    state_dir: &Path,
    branch: DefaultBranch,
    every: SignedDuration,
    now: Timestamp,
) -> Option<Work> {
    let is_active = matches!(
        event.moment,
        Moment::SessionStarts(_) | Moment::PromptSent { .. } | Moment::AfterTool { .. }
    );
    let of_wfs_own = event.step.is_some() || is_of_a_session_wf_started();
    if !is_active || of_wfs_own || event.session.is_empty() {
        return None;
    }
    let tree = tree_of(event)?;
    let fetches = Fetches::in_repository(Path::new(&tree.repository), &branch);
    let watch: Option<Watch> = kept(event, state_dir).read().ok().flatten();
    let is_told = event.subagent.is_none();
    let begins =
        is_told && (watch.is_none() || event.moment == Moment::SessionStarts(StartedBy::New));
    let looks = is_told
        && !begins
        && matches!(event.moment, Moment::AfterTool { .. })
        && fetches
            .last()
            .is_some_and(|last| !watch.is_some_and(|watch| watch.has_looked_at(&last)));
    let is_due = fetches.is_due(every, now);
    (begins || looks || is_due).then_some(Work {
        tree,
        branch,
        fetches,
        every,
        begins,
        looks,
        is_due,
    })
}

fn tree_of(event: &Event) -> Option<WorkTree> {
    let factorys = WorkTree::around(&std::env::current_dir().ok()?)?;
    let sessions = WorkTree::around(&event.folder)
        .filter(|sessions| sessions.repository == factorys.repository);
    Some(sessions.unwrap_or(factorys))
}

fn kept(event: &Event, state_dir: &Path) -> KeptForSession {
    KeptForSession::in_folder(state_dir, DIR, &event.session)
}

impl Work {
    pub fn done(
        &self,
        event: &Event,
        state_dir: &Path,
        now: Timestamp,
        limit: Duration,
    ) -> anyhow::Result<Answer> {
        let began = os::call_began();
        if self.begins {
            self.begin(event, state_dir, now, limit)?;
        }
        if self.looks {
            return self.look(event, state_dir, now, limit);
        }
        if self.is_due {
            let left = limit.saturating_sub(began.elapsed() + LEFT_TO_ANSWER);
            let limit = LONGEST_START_OF_A_FETCH.min(left);
            self.fetches
                .ask(state_dir, self.tree.folder(), self.every, now, limit)?;
        }
        Ok(Answer::Nothing)
    }

    fn checkout(&self, now: Timestamp, limit: Duration) -> Start {
        let named = (self.branch.remote.as_str(), self.branch.name.as_str());
        Start::new(self.tree.folder().to_path_buf(), named, now, limit)
    }

    fn begin(
        &self,
        event: &Event,
        state_dir: &Path,
        now: Timestamp,
        limit: Duration,
    ) -> anyhow::Result<()> {
        let looked_at = self.fetches.last().map(|last| last.tip);
        let watch = Watch {
            state: State::INITIAL.to_string(),
            started_from: self
                .checkout(now, limit)
                .commit_at(&self.branch.tracking())?,
            looked_at,
            named: BTreeSet::new(),
        };
        let kept = kept(event, state_dir);
        let _locked = kept.lock()?;
        kept.write(&watch, now)
    }

    fn look(
        &self,
        event: &Event,
        state_dir: &Path,
        now: Timestamp,
        limit: Duration,
    ) -> anyhow::Result<Answer> {
        let kept = kept(event, state_dir);
        let _locked = kept.lock()?;
        let (Some(mut watch), Some(last)) = (kept.read::<Option<Watch>>()?, self.fetches.last())
        else {
            return Ok(Answer::Nothing);
        };
        if watch.has_looked_at(&last) {
            return Ok(Answer::Nothing);
        }
        let moved = moved(&self.checkout(now, limit), &watch, &last.tip)?;
        let told = moved.and_then(|moved| watch.told_of(&moved, &self.branch));
        watch.looked_at = Some(last.tip);
        kept.write(&watch, now)?;
        Ok(told.map_or(Answer::Nothing, Answer::ForAgent))
    }
}

impl Watch {
    fn has_looked_at(&self, last: &Fetched) -> bool {
        self.looked_at.as_ref() == Some(&last.tip)
    }

    fn told_of(&mut self, moved: &Moved, branch: &DefaultBranch) -> Option<String> {
        let change = if moved.touching.is_empty() {
            Change::MoveApart
        } else {
            Change::MoveOntoItsFiles
        };
        let from: State = self.state.parse().unwrap_or(State::INITIAL);
        let to = from.on(change)?;
        tracing::info!(name: "branch_watch.moved", machine = State::NAME, from = %from, event = %change, to = %to, commits = moved.commits, touching = moved.touching.len(), "branch_watch.moved");
        let line = moved.line(branch, self);
        self.state = to.to_string();
        self.named
            .extend(moved.touching.iter().map(|commit| commit.id.clone()));
        Some(line)
    }
}

fn moved(git: &Start, watch: &Watch, tip: &str) -> anyhow::Result<Option<Moved>> {
    let Some(head) = git.commit_at("HEAD")? else {
        return Ok(None);
    };
    let lacking = [tip, "--not", head.as_str()];
    let since_the_start: Vec<&str> = lacking
        .into_iter()
        .chain(watch.started_from.as_deref())
        .collect();
    if count(git, &since_the_start)? == 0 {
        return Ok(None);
    }
    let commits = count(git, &lacking)?;
    let left_at = git
        .unless_none(&["merge-base", &head, tip])?
        .unwrap_or_else(|| head.clone());
    let changed = changed_since(git, &left_at)?;
    let mut touching = Vec::new();
    if !changed.is_empty() {
        let log = [
            "log",
            "-z",
            "--no-color",
            "--no-renames",
            "--diff-merges=combined",
            "--name-only",
            ONE_COMMIT,
        ];
        touching = commits_in(&git.git(&[&log[..], &lacking, &["--"]].concat())?);
        for commit in &mut touching {
            commit.files.retain(|file| changed.contains(file));
        }
        touching.retain(|commit| !commit.files.is_empty() && !watch.named.contains(&commit.id));
    }
    Ok(Some(Moved { commits, touching }))
}

fn count(git: &Start, range: &[&str]) -> anyhow::Result<usize> {
    let count = git.git(&[&["rev-list", "--count"][..], range].concat())?;
    Ok(count.parse()?)
}

fn changed_since(git: &Start, left_at: &str) -> anyhow::Result<BTreeSet<String>> {
    let tracked = git.git(&[
        "diff",
        "-z",
        "--name-only",
        "--no-renames",
        "--no-relative",
        "--no-ext-diff",
        left_at,
        "--",
    ])?;
    let untracked = git.git(&["ls-files", "-z", "--others", "--exclude-standard"])?;
    Ok(tracked
        .split('\0')
        .chain(untracked.split('\0'))
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect())
}

fn commits_in(log: &str) -> Vec<Commit> {
    log.split(BEGINS_A_COMMIT)
        .filter_map(|commit| {
            let mut parts = commit.split('\0');
            let mut about = parts.next()?.splitn(3, '\t');
            Some(Commit {
                id: about.next()?.to_owned(),
                short: about.next()?.to_owned(),
                subject: about.next()?.to_owned(),
                files: parts
                    .map(|name| name.trim_start_matches('\n'))
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect(),
            })
        })
        .collect()
}

impl Moved {
    fn line(&self, branch: &DefaultBranch, watch: &Watch) -> String {
        let DefaultBranch { remote, name, .. } = branch;
        let commits = match self.commits {
            1 => String::from("1 commit"),
            many => format!("{many} commits"),
        };
        let since = if watch.started_from.is_some() {
            " since this session started"
        } else {
            ""
        };
        let moved = format!("{remote}/{name} has moved{since}: this checkout lacks {commits}");
        let more = if watch.named.is_empty() { "" } else { " more" };
        let touch = match self.touching.len() {
            0 if self.commits == 1 => {
                return format!("{moved}, which touches no file changed here.");
            }
            0 => return format!("{moved}, and none touches a file changed here."),
            1 => format!("1{more} touches"),
            many => format!("{many}{more} touch"),
        };
        let named = listed(&self.touching, COMMITS_NAMED, Commit::shown);
        on_one_line(&format!(
            "{moved}, and {touch} files changed here: {named}."
        ))
    }
}

impl Commit {
    fn shown(&self) -> String {
        format!(
            "{} \"{}\" ({})",
            self.short,
            crate::report::cut(&self.subject, LONGEST_SUBJECT),
            listed(&self.files, FILES_NAMED, String::clone)
        )
    }
}

fn listed<T>(all: &[T], most: usize, shown: impl Fn(&T) -> String) -> String {
    let named: Vec<String> = all.iter().take(most).map(shown).collect();
    let more = match all.len() - named.len() {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    format!("{}{more}", named.join(", "))
}
