use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use serde::Deserialize;
use serde::de::IgnoredAny;
use wf::guard::CheckoutsThen;
use wf::hook::{App, Call};
use wf::report::BASH_TOOL;
use wf::report::shell::{FilesWritten, files_written_around};

use super::acts::{
    Act, Does, Left, acts_in, branch_named, folder_of, left_by, opens_a_pull_request,
    switches_branch, what_ran,
};
use super::lines::{Lines, patch_told_in};
use crate::checkouts::without_dots;
use crate::codex;
use crate::event::{Event, RepliesMade, What};
use crate::line::was_written_by_the_app;
use crate::read::read_seeing_each_line;
use crate::search::{may_commit, told_with_their_branches};
use crate::sessions::Written;

const PULL_REQUEST_LINE: &str = "pr-link";
const OF_GIT: &str = ".git";
const OPENS_A_PULL_REQUEST: [&str; 2] = ["pull_request_create", "create_pull_request"];
const WAS_THERE_ALREADY: &str = "\"created\":false";
const EDITED_BY_CODEX: &str = "changes";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub at: Timestamp,
    pub file: String,
    pub checkout: PathBuf,
    pub branch: Option<String>,
    pub lines: Lines,
    pub in_reply: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub at: Timestamp,
    pub id: String,
    pub checkout: Option<PathBuf>,
    pub branch: Option<String>,
    pub is_of_another_repository: bool,
    pub in_reply: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub number: u64,
    pub in_reply: Option<String>,
}

#[derive(Debug, Default)]
pub struct Worked {
    pub session: String,
    pub first: Option<Timestamp>,
    pub last: Option<Timestamp>,
    pub edits: Vec<Edit>,
    pub made: Vec<Made>,
    pub named: BTreeSet<u64>,
    pub opened: Vec<Opened>,
    pub replies: RepliesMade,
    pub interruptions: u64,
    pub refusals_with_a_reason: u64,
}

pub struct Checkouts {
    known: BTreeSet<PathBuf>,
    then: CheckoutsThen,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequestLine {
    #[serde(rename = "type")]
    kind: String,
    pr_number: Option<u64>,
    pr_repository: Option<String>,
    forked_from: Option<IgnoredAny>,
}

struct Writing {
    named: PathBuf,
    file: String,
    top: PathBuf,
    branch: Option<String>,
    follows_a_switch: bool,
    lines: Lines,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Checkout(PathBuf),
    AnotherRepository,
    Unknown,
}

struct InGit {
    does: Does,
    place: Place,
}

impl InGit {
    fn top(&self) -> Option<&PathBuf> {
        match &self.place {
            Place::Checkout(top) => Some(top),
            Place::AnotherRepository | Place::Unknown => None,
        }
    }
}

struct Pending {
    in_reply: Option<String>,
    is_copied_from_another_session: bool,
    writes: Vec<Writing>,
    in_the_shell: Option<(String, PathBuf)>,
    may_commit: bool,
    acts: Vec<InGit>,
    opens: Option<Opens>,
}

#[derive(Clone, Copy)]
enum Opens {
    InTheShell,
    ByATool,
}

fn without_links(top: &Path) -> PathBuf {
    top.canonicalize().unwrap_or_else(|_| top.to_path_buf())
}

impl Checkouts {
    pub fn new(work_trees: impl Iterator<Item = PathBuf>) -> Checkouts {
        let known: BTreeSet<PathBuf> = work_trees
            .flat_map(|tree| [tree.canonicalize().ok(), Some(tree)])
            .flatten()
            .collect();
        Checkouts {
            then: CheckoutsThen::new(known.iter().cloned(), []),
            known,
        }
    }

    fn top_of<'p>(&'p self, path: &'p Path, started_in: Option<&'p Path>) -> Option<&'p Path> {
        let is_of_ours = |top: &&Path| top.ancestors().any(|above| self.known.contains(above));
        self.then
            .around(path)
            .filter(is_of_ours)
            .or_else(|| started_in.filter(|started_in| path.starts_with(started_in)))
    }
}

fn pull_requests_in(text: &str, repositories: &[String]) -> Vec<u64> {
    text.split(|letter: char| letter.is_whitespace() || letter == '"')
        .filter_map(|word| {
            let (before, number) = word.split_once("/pull/")?;
            let is_ours = repositories.iter().any(|ours| {
                before
                    .len()
                    .checked_sub(ours.len())
                    .and_then(|start| before.get(start..))
                    .is_some_and(|named| named.eq_ignore_ascii_case(ours))
                    && before[..before.len() - ours.len()].ends_with('/')
            });
            number.parse().ok().filter(|_| is_ours)
        })
        .collect()
}

fn all_of(written: FilesWritten) -> Vec<PathBuf> {
    [written.named, written.only_removed].concat()
}

fn written_before_its_last_command(command: &str, folder: &Path) -> Vec<PathBuf> {
    let seen = Cell::new(0_usize);
    let count = || {
        seen.set(seen.get() + 1);
        seen.get()
    };
    files_written_around(command, folder, |_| count() == 0);
    let last = seen.replace(0);
    all_of(files_written_around(command, folder, |_| count() == last).before)
}

fn files_named(call: &Call) -> Vec<PathBuf> {
    let by_codex = call.input[EDITED_BY_CODEX].as_object();
    let by_codex = by_codex
        .into_iter()
        .flat_map(|changes| changes.keys())
        .map(PathBuf::from);
    App::ClaudeCode
        .edited_files(call)
        .into_iter()
        .map(Path::to_path_buf)
        .chain(by_codex)
        .collect()
}

struct Reader<'a> {
    checkouts: &'a Checkouts,
    repositories: &'a [String],
    started_in: Option<PathBuf>,
    said_to_be_on: Option<(PathBuf, String)>,
    on: HashMap<PathBuf, Option<String>>,
    pending: HashMap<String, Pending>,
    patch: Option<Lines>,
    reply: Option<String>,
    found: Worked,
}

impl Reader<'_> {
    fn see(&mut self, line: &[u8]) {
        self.patch = patch_told_in(line);
        let is_one = line
            .windows(PULL_REQUEST_LINE.len())
            .take(64)
            .any(|part| part == PULL_REQUEST_LINE.as_bytes());
        if !is_one {
            return;
        }
        if let Ok(PullRequestLine {
            kind,
            pr_number: Some(number),
            pr_repository: Some(repository),
            forked_from: None,
        }) = serde_json::from_slice(line)
            && kind == PULL_REQUEST_LINE
            && self
                .repositories
                .iter()
                .any(|ours| ours.eq_ignore_ascii_case(&repository))
        {
            self.found.named.insert(number);
        }
    }

    fn take(&mut self, event: Event) {
        let found = &mut self.found;
        found.replies.see(&event);
        let is_copied_from_another_session = event.is_copied_from_another_session;
        if !is_copied_from_another_session {
            found.first = Some(found.first.map_or(event.at, |first| first.min(event.at)));
            found.last = Some(found.last.map_or(event.at, |last| last.max(event.at)));
        }
        if self.started_in.is_none() {
            let folder = event.folder.as_deref();
            self.started_in = folder.map(Path::to_path_buf);
        }
        if let Some(said) = event.folder.clone().zip(event.branch) {
            self.said_to_be_on = Some(said);
        }
        match event.what {
            What::Interruption if !event.by_subagent && !is_copied_from_another_session => {
                self.found.interruptions += 1;
            }
            What::Tokens { reply, .. } => self.reply = reply,
            What::Call {
                id: Some(id),
                tool,
                input,
                cwd,
            } => {
                let folder = cwd.or(event.folder).unwrap_or_default();
                let call = Call {
                    id: None,
                    tool,
                    input,
                };
                if let Some(pending) = self.called(&call, &folder) {
                    let pending = Pending {
                        is_copied_from_another_session,
                        ..pending
                    };
                    self.pending.insert(id, pending);
                }
            }
            What::Result {
                call: Some(call),
                failed,
                refused,
                refused_by_a_person,
                said,
                ..
            } => {
                let reason = refused_by_a_person.and_then(|refused| refused.reason);
                if !is_copied_from_another_session
                    && reason.is_some_and(|reason| !was_written_by_the_app(&reason))
                {
                    self.found.refusals_with_a_reason += 1;
                }
                if let Some(pending) = self.pending.remove(&call).filter(|_| !refused) {
                    let patch = self.patch.take();
                    self.answered(pending, event.at, failed, &said, patch);
                }
            }
            _ => {}
        }
    }

    fn top_of(&self, folder: &Path) -> Option<PathBuf> {
        let folder = without_dots(folder);
        let top = self.checkouts.top_of(&folder, self.started_in.as_deref())?;
        Some(top.to_path_buf())
    }

    fn place_of(&self, folder: Option<PathBuf>) -> Place {
        folder.map_or(Place::Unknown, |folder| {
            self.top_of(&folder)
                .map_or(Place::AnotherRepository, Place::Checkout)
        })
    }

    fn acts_of(&self, acts: Vec<Act>) -> Vec<InGit> {
        acts.into_iter()
            .map(|act| InGit {
                does: act.does,
                place: self.place_of(act.folder),
            })
            .collect()
    }

    fn called(&mut self, call: &Call, folder: &Path) -> Option<Pending> {
        if let Some((folder, branch)) = self.said_to_be_on.take()
            && let Some(top) = self.top_of(&folder)
        {
            self.on.insert(top, branch_named(&branch));
        }
        let command = call.input["command"]
            .as_str()
            .filter(|_| call.tool == BASH_TOOL);
        let ran = command.map_or_else(Vec::new, |command| what_ran(command, folder));
        let may_commit = command.is_some_and(may_commit);
        let mut acts = self.acts_of(acts_in(&ran));
        if may_commit && !acts.iter().any(|act| act.does == Does::Commits) {
            acts.push(InGit {
                does: Does::Commits,
                place: self.place_of(ran.last().and_then(folder_of)),
            });
        }
        let (files, after_a_switch) = match command {
            Some(command) => {
                let written = files_written_around(command, folder, switches_branch);
                let before = [all_of(written.before), all_of(written.by_what_it_printed)];
                (before.concat(), all_of(written.after))
            }
            None => (files_named(call), Vec::new()),
        };
        let opens = match command {
            Some(_) => (ran.iter())
                .any(|found| opens_a_pull_request(&found.ran))
                .then_some(Opens::InTheShell),
            None => OPENS_A_PULL_REQUEST
                .iter()
                .any(|name| call.tool.ends_with(name))
                .then_some(Opens::ByATool),
        };
        let written = |named: PathBuf, comes_after_a_switch: bool| {
            let file = without_dots(&folder.join(&named));
            let top = self.top_of(file.parent()?)?;
            let inside = file.strip_prefix(&top).ok()?;
            if inside.starts_with(OF_GIT) {
                return None;
            }
            let switches_there =
                |act: &InGit| act.does == Does::SwitchesBranch && act.top() == Some(&top);
            Some(Writing {
                file: inside.to_string_lossy().into_owned(),
                branch: self.on.get(&top).cloned().flatten(),
                follows_a_switch: comes_after_a_switch && acts.iter().any(switches_there),
                lines: match command {
                    Some(_) => Lines::Unknown,
                    None => Lines::asked_for(&call.input, &named),
                },
                named,
                top,
            })
        };
        let before = files.into_iter().map(|file| (file, false));
        let after = after_a_switch.into_iter().map(|file| (file, true));
        let writes: Vec<Writing> = before
            .chain(after)
            .filter_map(|(file, comes_after)| written(file, comes_after))
            .collect();
        let is_awaited = !acts.is_empty() || !writes.is_empty() || opens.is_some();
        is_awaited.then(|| Pending {
            in_reply: self.reply.clone(),
            is_copied_from_another_session: false,
            in_the_shell: command
                .filter(|_| !writes.is_empty())
                .map(|command| (command.to_owned(), folder.to_path_buf())),
            writes,
            may_commit: may_commit || acts.iter().any(|act| act.does == Does::Commits),
            acts,
            opens,
        })
    }

    fn told_of_commits(&mut self, pending: &Pending, at: Timestamp, said: &str) {
        let told: Vec<_> = told_with_their_branches(said).collect();
        let commits = (pending.acts.iter()).filter(|act| act.does == Does::Commits);
        let places: Vec<&Place> = commits.map(|act| &act.place).collect();
        let each_is_told = places.len() == told.len();
        let all_are = |is_so: fn(&Place) -> bool| places.iter().all(|place| is_so(place));
        let first = places.first().copied();
        let the_only_one = first.filter(|first| places.iter().all(|place| place == first));
        let made = told.into_iter().enumerate().map(|(nth, (branch, commit))| {
            let is_so = |is_so: fn(&Place) -> bool| match each_is_told {
                true => is_so(places[nth]),
                false => all_are(is_so),
            };
            let is_here = is_so(|place| matches!(place, Place::Checkout(_)));
            let place = match each_is_told {
                true => Some(places[nth]),
                false => the_only_one,
            };
            let checkout = match place {
                Some(Place::Checkout(top)) => Some(without_links(top)),
                _ => None,
            };
            Made {
                at,
                id: commit.id,
                checkout,
                branch: branch_named(branch).filter(|_| is_here),
                is_of_another_repository: is_so(|place| *place == Place::AnotherRepository),
                in_reply: pending.in_reply.clone(),
            }
        });
        self.found.made.extend(made);
    }

    fn is_left_on(&mut self, acts: &[InGit], said: &str) {
        let tops: BTreeSet<Option<&PathBuf>> = acts.iter().map(InGit::top).collect();
        let is_told_of_one = tops.len() == 1;
        for top in tops.into_iter().flatten() {
            let there: Vec<Does> = acts
                .iter()
                .filter(|act| act.top() == Some(top))
                .map(|act| act.does)
                .collect();
            let left = match is_told_of_one {
                true => left_by(&there, said),
                false if there.contains(&Does::SwitchesBranch) => Left::OnAnUnknownBranch,
                false => Left::WhereItWas,
            };
            match left {
                Left::On(branch) => self.on.insert(top.clone(), Some(branch)),
                Left::OnAnUnknownBranch => self.on.insert(top.clone(), None),
                Left::WhereItWas => None,
            };
        }
    }

    fn answered(
        &mut self,
        mut pending: Pending,
        at: Timestamp,
        failed: bool,
        said: &str,
        patch: Option<Lines>,
    ) {
        if pending.is_copied_from_another_session {
            self.is_left_on(&pending.acts, said);
            return;
        }
        let patch = patch.filter(|_| pending.in_the_shell.is_none());
        if pending.may_commit {
            self.told_of_commits(&pending, at, said);
        }
        self.is_left_on(&pending.acts, said);
        if failed {
            let stands = pending
                .in_the_shell
                .map_or_else(Vec::new, |(command, folder)| {
                    written_before_its_last_command(&command, &folder)
                });
            pending.writes.retain(|write| stands.contains(&write.named));
        }
        for write in pending.writes {
            let branch = match write.follows_a_switch {
                true => self.on.get(&write.top).cloned().flatten(),
                false => write.branch,
            };
            self.found.edits.push(Edit {
                at,
                file: write.file,
                checkout: without_links(&write.top),
                branch,
                lines: patch.clone().unwrap_or(write.lines),
                in_reply: pending.in_reply.clone(),
            });
        }
        if failed {
            return;
        }
        let mut opened = pull_requests_in(said, self.repositories);
        match pending.opens {
            Some(Opens::InTheShell) => {}
            Some(Opens::ByATool) if !said.contains(WAS_THERE_ALREADY) => opened.truncate(1),
            Some(Opens::ByATool) | None => opened.clear(),
        }
        let opened = opened.into_iter().map(|number| Opened {
            number,
            in_reply: pending.in_reply.clone(),
        });
        self.found.opened.extend(opened);
    }
}

fn told_its_branch_once(mut event: Event, start_not_yet_told: &mut Option<PathBuf>) -> Event {
    let is_at_the_start = start_not_yet_told
        .take_if(|start| event.folder.as_ref() == Some(&*start))
        .is_some();
    event.branch = event.branch.filter(|_| is_at_the_start);
    event
}

impl Worked {
    pub fn read(
        written: &Written,
        checkouts: &Checkouts,
        repositories: &[String],
    ) -> anyhow::Result<Worked> {
        let mut reader = Reader {
            checkouts,
            repositories,
            started_in: None,
            said_to_be_on: None,
            on: HashMap::new(),
            pending: HashMap::new(),
            patch: None,
            reply: None,
            found: Worked {
                session: written.session.clone(),
                ..Worked::default()
            },
        };
        for path in &written.files {
            reader.reply = None;
            reader.said_to_be_on = None;
            reader.on.clear();
            let unread = || format!("cannot read the transcript {}", path.display());
            let lines = BufReader::new(File::open(path).with_context(unread)?);
            if written.is_of_codex {
                let meta = codex::meta_of(path).with_context(unread)?;
                let mut start_not_yet_told = meta.map(|meta| meta.cwd);
                codex::read(lines, |event| {
                    reader.take(told_its_branch_once(event, &mut start_not_yet_told));
                })
                .with_context(unread)?;
            } else {
                let reader = std::cell::RefCell::new(&mut reader);
                read_seeing_each_line(
                    lines,
                    |line| reader.borrow_mut().see(line),
                    |event| reader.borrow_mut().take(event),
                )
                .with_context(unread)?;
            }
        }
        Ok(reader.found)
    }

    pub fn keep_only_what_no_earlier_session_did(&mut self, made_before: &mut HashSet<String>) {
        let own = std::mem::take(&mut self.replies).that_no_earlier_session_made(made_before);
        let is_own =
            |reply: &Option<String>| reply.as_ref().is_none_or(|reply| own.contains(reply));
        self.edits.retain(|edit| is_own(&edit.in_reply));
        self.made.retain(|made| is_own(&made.in_reply));
        self.opened.retain(|opened| is_own(&opened.in_reply));
    }

    pub fn first_edits(&self) -> HashMap<&str, Timestamp> {
        let mut first: HashMap<&str, Timestamp> = HashMap::new();
        for edit in &self.edits {
            let at = first.entry(&edit.file).or_insert(edit.at);
            *at = (*at).min(edit.at);
        }
        first
    }

    pub fn on_branches(&self) -> impl Iterator<Item = (&str, Timestamp)> {
        let edited = self.edits.iter().map(|edit| (&edit.branch, edit.at));
        let made = self.made.iter().map(|made| (&made.branch, made.at));
        edited
            .chain(made)
            .filter_map(|(branch, at)| Some((branch.as_deref()?, at)))
    }

    pub fn last_work(&self) -> Option<(Timestamp, Option<&str>)> {
        let edited = self.edits.iter().map(|edit| (edit.at, &edit.branch));
        let made = (self.made.iter())
            .filter(|made| !made.is_of_another_repository)
            .map(|made| (made.at, &made.branch));
        let (at, branch) = edited.chain(made).max_by_key(|(at, _)| *at)?;
        Some((at, branch.as_deref()))
    }

    pub fn last_branch(&self) -> Option<&str> {
        self.last_work()?.1
    }
}

#[cfg(test)]
mod tests {
    use super::pull_requests_in;

    #[test]
    fn only_the_whole_address_of_a_pull_request_of_this_repository_names_one() {
        let ours = [String::from("o/r")];
        let said = "remote: https://github.com/o/r/pull/new/greet\nhttps://github.com/O/R/pull/7\nhttps://github.com/o/r/pull/8#issuecomment-1\nhttps://github.com/zo/r/pull/9\nhttps://github.com/o/other/pull/10 {\"url\":\"https://github.com/o/r/pull/11\"}";
        assert_eq!(pull_requests_in(said, &ours), [7, 11]);
    }
}
