use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use lane::{CheckAnswer, CheckInTree, UnfinishedChecks};
use serde_json::Value;
use wf::report::shell::{FilesWritten, Place, Ran, everything_ran_with_the_files_it_wrote};
use wf::report::{BASH_TOOL, EDIT_TOOLS, READ_TOOL};

use super::{Compacted, FileReadAgain, OUTSIDE, Size, ToolAnswers};
use crate::check::NamedChecks;
use crate::checkouts::{Checkouts, without_dots};
use crate::event::{Event, What};

const UNKNOWN_TOOL: &str = "unknown";
const NAMES_THE_FILE: [&str; 2] = ["file_path", "notebook_path"];
const CHANGES_OF_CODEX: &str = "changes";
const GIT: &str = "git";
const GIT_CHANGES_FILES: [&str; 12] = [
    "am",
    "checkout",
    "cherry-pick",
    "clean",
    "merge",
    "pull",
    "rebase",
    "reset",
    "restore",
    "revert",
    "stash",
    "switch",
];

#[derive(Debug, Default)]
struct Written {
    files: Vec<PathBuf>,
    something_not_named: bool,
}

struct AskedCheck {
    name: String,
    directory: Option<PathBuf>,
    starts_over: bool,
}

enum Did {
    Showed(PathBuf),
    Wrote(Written),
    Ran(CheckInTree),
    Asked(AskedCheck),
}

#[derive(Default)]
struct Call {
    tool: String,
    by_subagent: bool,
    is_in_shell: bool,
    did_in_order: Vec<Did>,
}

struct Seen<T> {
    before_the_compaction: BTreeSet<T>,
    since: BTreeSet<T>,
}

pub(super) struct Session<'a> {
    named: &'a NamedChecks,
    checkouts: Checkouts,
    written_by_subagents: std::iter::Peekable<std::vec::IntoIter<(Timestamp, Written)>>,
    calls: HashMap<String, Call>,
    files: Seen<PathBuf>,
    checks: Seen<CheckInTree>,
    still_running: UnfinishedChecks<Option<String>>,
    answers: BTreeMap<String, ToolAnswers>,
    read_again: BTreeMap<String, u64>,
    found: Compacted,
}

impl Written {
    fn is_nothing(&self) -> bool {
        self.files.is_empty() && !self.something_not_named
    }
}

impl From<FilesWritten> for Written {
    fn from(files: FilesWritten) -> Written {
        let all = files.named.iter().chain(&files.only_removed);
        Written {
            files: all.map(|file| without_dots(file)).collect(),
            something_not_named: files.something_not_named,
        }
    }
}

impl<T> Default for Seen<T> {
    fn default() -> Seen<T> {
        Seen {
            before_the_compaction: BTreeSet::new(),
            since: BTreeSet::new(),
        }
    }
}

impl<T: Ord> Seen<T> {
    fn is_compacted(&mut self) {
        self.before_the_compaction.append(&mut self.since);
    }

    fn forget(&mut self, is_changed: impl Fn(&T) -> bool) {
        self.before_the_compaction.retain(|one| !is_changed(one));
        self.since.retain(|one| !is_changed(one));
    }

    fn see(&mut self, one: T) -> bool {
        let is_seen_again = self.before_the_compaction.contains(&one);
        self.since.insert(one);
        is_seen_again
    }
}

fn changes_files_with_git(ran: &Ran) -> bool {
    let mut args = ran.args.iter();
    ran.program == GIT && args.any(|arg| GIT_CHANGES_FILES.contains(&arg.as_str()))
}

impl Call {
    fn of(tool: String, input: &Value, folder: &Path, named: &NamedChecks) -> Call {
        let mut call = Call::default();
        let text = |field: &str| input[field].as_str();
        if let Some(command) = text("command").filter(|_| tool == BASH_TOOL) {
            call.run_in_shell(command, folder, named);
        } else if tool == READ_TOOL {
            let file = text("file_path").map(|file| without_dots(&folder.join(file)));
            call.did_in_order.extend(file.map(Did::Showed));
        } else if EDIT_TOOLS.contains(&tool.as_str()) {
            let changed = input[CHANGES_OF_CODEX].as_object();
            let changed = changed.into_iter().flat_map(|files| files.keys());
            let files = NAMES_THE_FILE.into_iter().filter_map(text);
            let files = files
                .chain(changed.map(String::as_str))
                .map(|file| without_dots(&folder.join(file)))
                .collect();
            call.did_in_order.push(Did::Wrote(Written {
                files,
                something_not_named: false,
            }));
        } else if tool == lane::served_name(lane::RUN_CHECK_TOOL) {
            call.did_in_order.push(Did::Asked(AskedCheck {
                name: lane::check_asked_for(input),
                directory: text("directory").map(PathBuf::from),
                starts_over: input["restart"] == true,
            }));
        }
        call.tool = tool;
        call
    }

    fn run_in_shell(&mut self, command: &str, folder: &Path, named: &NamedChecks) {
        self.is_in_shell = true;
        let mut checks_in_this_pipeline = Vec::new();
        for step in everything_ran_with_the_files_it_wrote(command, folder) {
            if !step.ran.as_ref().is_some_and(|ran| ran.is_fed_by_a_pipe) {
                self.did_in_order.append(&mut checks_in_this_pipeline);
            }
            let here = step.ran.filter(|ran| ran.place == Place::ThisMachine);
            let mut written = Written::from(step.wrote);
            written.something_not_named |= here
                .as_ref()
                .is_some_and(|here| changes_files_with_git(&here.ran));
            self.did_in_order
                .extend(step.shows.into_iter().map(Did::Showed));
            if !written.is_nothing() {
                self.did_in_order.push(Did::Wrote(written));
            }
            if let Some(check) = here.filter(|here| named.name(&here.ran)) {
                let words: Vec<String> = std::iter::once(check.ran.program)
                    .chain(check.ran.args)
                    .collect();
                checks_in_this_pipeline.push(Did::Ran(CheckInTree {
                    check: lane::shell_join(&words),
                    tree: check.folder,
                }));
            }
        }
        self.did_in_order.append(&mut checks_in_this_pipeline);
    }

    fn did_nothing(&self, failed: bool, refused: bool) -> bool {
        refused || (failed && !self.is_in_shell)
    }
}

#[derive(Default)]
pub(super) struct WrittenBySubagents {
    calls: HashMap<String, Call>,
    written: Vec<(Timestamp, Written)>,
}

impl WrittenBySubagents {
    pub(super) fn take(&mut self, event: Event, named: &NamedChecks) {
        match event.what {
            What::Call {
                id: Some(id),
                tool,
                input,
                cwd,
            } => {
                let folder = cwd.or(event.folder).unwrap_or_default();
                self.calls
                    .insert(id, Call::of(tool, &input, &folder, named));
            }
            What::Result {
                call: Some(call),
                failed,
                refused,
                ..
            } => {
                let call = self.calls.remove(&call);
                if let Some(call) = call.filter(|call| !call.did_nothing(failed, refused)) {
                    let did = call.did_in_order.into_iter();
                    self.written.extend(did.filter_map(|did| match did {
                        Did::Wrote(written) => Some((event.at, written)),
                        Did::Showed(_) | Did::Ran(_) | Did::Asked(_) => None,
                    }));
                }
            }
            _ => {}
        }
    }
}

impl<'a> Session<'a> {
    pub(super) fn new(
        session: &str,
        named: &'a NamedChecks,
        checkouts: Checkouts,
        subagents: WrittenBySubagents,
    ) -> Session<'a> {
        let mut written = subagents.written;
        written.sort_by_key(|(at, _)| *at);
        Session {
            named,
            checkouts,
            written_by_subagents: written.into_iter().peekable(),
            calls: HashMap::new(),
            files: Seen::default(),
            checks: Seen::default(),
            still_running: UnfinishedChecks::default(),
            answers: BTreeMap::new(),
            read_again: BTreeMap::new(),
            found: Compacted {
                session: session.to_owned(),
                ..Compacted::default()
            },
        }
    }

    pub(super) fn take(&mut self, event: Event) {
        while let Some((_, written)) = self.written_by_subagents.next_if(|(at, _)| *at <= event.at)
        {
            self.wrote(&written);
        }
        match event.what {
            What::Call {
                id: Some(id),
                tool,
                input,
                cwd,
            } => {
                let folder = cwd.or(event.folder).unwrap_or_default();
                let mut call = Call::of(tool, &input, &folder, self.named);
                call.by_subagent = event.by_subagent;
                self.calls.insert(id, call);
            }
            What::Result {
                call,
                failed,
                refused,
                said,
                ..
            } => {
                let call = call.and_then(|call| self.calls.remove(&call));
                let by_subagent =
                    event.by_subagent || call.as_ref().is_some_and(|call| call.by_subagent);
                if !by_subagent {
                    self.fills_the_conversation(call.as_ref(), &said);
                }
                if let Some(call) = call.filter(|call| !call.did_nothing(failed, refused)) {
                    self.did(call, by_subagent, &said);
                }
            }
            What::Compaction {
                tokens_before,
                tokens_after,
            } if !event.by_subagent => {
                self.files.is_compacted();
                self.checks.is_compacted();
                let answers = std::mem::take(&mut self.answers);
                if !event.is_copied_from_another_session {
                    super::add_answers(&mut self.found.answers_before, answers.into_values());
                    self.found.compactions.push(Size {
                        at: event.at,
                        tokens_before,
                        tokens_after,
                    });
                }
            }
            _ => {}
        }
    }

    fn fills_the_conversation(&mut self, call: Option<&Call>, said: &str) {
        let tool = call.map_or(UNKNOWN_TOOL, |call| call.tool.as_str());
        let answers = self
            .answers
            .entry(tool.to_owned())
            .or_insert_with(|| ToolAnswers {
                tool: tool.to_owned(),
                answers: 0,
                bytes: 0,
            });
        answers.answers += 1;
        answers.bytes += said.len() as u64;
    }

    fn wrote(&mut self, written: &Written) {
        self.files
            .forget(|read| written.files.iter().any(|file| read.starts_with(file)));
        let in_a_checkout = |file: &PathBuf| self.checkouts.inside(file).is_some();
        if written.something_not_named || written.files.iter().any(in_a_checkout) {
            self.checks.forget(|_| true);
        }
    }

    fn is_compacted(&self) -> bool {
        !self.found.compactions.is_empty()
    }

    fn did(&mut self, call: Call, by_subagent: bool, said: &str) {
        let mut shown = BTreeSet::new();
        for did in call.did_in_order {
            match did {
                Did::Wrote(written) => self.wrote(&written),
                _ if by_subagent => {}
                Did::Showed(file) => {
                    let is_read_again = self.files.see(file.clone());
                    if shown.insert(file.clone()) {
                        self.read(&file, is_read_again);
                    }
                }
                Did::Ran(check) => self.ran(check),
                Did::Asked(asked) => self.was_told_of(&asked, said),
            }
        }
    }

    fn read(&mut self, file: &Path, is_read_again: bool) {
        if !self.is_compacted() {
            return;
        }
        self.found.reads_since += 1;
        if is_read_again {
            self.found.reads_again += 1;
            let name = self.checkouts.inside(file).map_or_else(
                || OUTSIDE.to_owned(),
                |inside| inside.to_string_lossy().into_owned(),
            );
            *self.read_again.entry(name).or_default() += 1;
        }
    }

    fn ran(&mut self, check: CheckInTree) {
        let is_run_again = self.checks.see(check);
        if self.is_compacted() {
            self.found.checks_since += 1;
            self.found.checks_again += u64::from(is_run_again);
        }
    }

    fn was_told_of(&mut self, asked: &AskedCheck, said: &str) {
        let running = &mut self.still_running;
        let tree = running.tree_answered_about(asked.directory.as_deref(), said);
        let answers = match asked.name == lane::ALL_NEEDED {
            true => CheckAnswer::each_in_words(said),
            false => vec![(asked.name.as_str(), said)],
        };
        for (check, answer) in answers {
            let of = CheckInTree {
                check: check.to_owned(),
                tree: tree.clone(),
            };
            let job = CheckAnswer::job_in_words(answer).map(str::to_owned);
            let ran_before = self.still_running.runs.remove(&of);
            match CheckAnswer::in_words(answer) {
                Some(CheckAnswer::Running) => {
                    self.still_running.runs.insert(of.clone(), job.clone());
                }
                Some(CheckAnswer::Passed | CheckAnswer::Failed | CheckAnswer::NoVerdict) => {}
                Some(CheckAnswer::AlreadyPassed | CheckAnswer::NotStarted) | None => continue,
            }
            let is_the_same_run = !asked.starts_over
                && ran_before
                    .is_some_and(|before| before.is_none() || job.is_none() || before == job);
            if !is_the_same_run {
                self.ran(of);
            }
        }
    }

    pub(super) fn end(self) -> Compacted {
        let files = self.read_again.into_iter();
        Compacted {
            files: files
                .map(|(file, reads)| FileReadAgain {
                    file,
                    sessions: 1,
                    reads,
                })
                .collect(),
            ..self.found
        }
    }
}
