use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use serde::Deserialize;
use wf::guard::CheckoutsThen;
use wf::hook::{App, Call};
use wf::report::BASH_TOOL;
use wf::report::shell::{everything_ran_from, files_written};

use crate::codex;
use crate::event::{Event, What};
use crate::read::read_seeing_each_line;
use crate::search::{may_commit, told_with_their_branches};
use crate::sessions::Written;

const PULL_REQUEST_LINE: &str = "pr-link";
const DETACHED: [&str; 2] = ["HEAD", "detached HEAD"];
const OF_GIT: &str = ".git";
const OPENS_A_PULL_REQUEST: [&str; 2] = ["pull_request_create", "create_pull_request"];
const WAS_THERE_ALREADY: &str = "\"created\":false";
const GH: &str = "gh";
const OPENS_WITH_GH: [&[&str]; 2] = [&["pr", "create"], &["pr", "new"]];
const EDITED_BY_CODEX: &str = "changes";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub at: Timestamp,
    pub file: String,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub at: Timestamp,
    pub id: String,
    pub branch: Option<String>,
}

#[derive(Debug, Default)]
pub struct Worked {
    pub session: String,
    pub first: Option<Timestamp>,
    pub last: Option<Timestamp>,
    pub edits: Vec<Edit>,
    pub made: Vec<Made>,
    pub named: BTreeSet<u64>,
    pub opened: BTreeSet<u64>,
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
}

struct Pending {
    files: Vec<(String, Option<String>)>,
    may_commit: bool,
    opens: Option<Opens>,
}

#[derive(Clone, Copy)]
enum Opens {
    InTheShell,
    ByATool,
}

fn without_dots(path: &Path) -> PathBuf {
    let mut found = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                found.pop();
            }
            part => found.push(part),
        }
    }
    found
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

fn branch_named(name: &str) -> Option<String> {
    (!name.is_empty() && !DETACHED.contains(&name)).then(|| name.to_owned())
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

fn opens_with_gh(command: &str, folder: &Path) -> bool {
    let may_open = OPENS_WITH_GH
        .iter()
        .any(|words| words.iter().all(|word| command.contains(word)));
    command.contains(GH)
        && may_open
        && everything_ran_from(command, folder).iter().any(|found| {
            found.ran.program == GH
                && OPENS_WITH_GH.iter().any(|words| {
                    let mut pairs = found.ran.args.windows(words.len());
                    pairs.any(|args| args == *words)
                })
        })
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
    pending: HashMap<String, Pending>,
    found: Worked,
}

impl Reader<'_> {
    fn see(&mut self, line: &[u8]) {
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
        found.first = Some(found.first.map_or(event.at, |first| first.min(event.at)));
        found.last = Some(found.last.map_or(event.at, |last| last.max(event.at)));
        if self.started_in.is_none() {
            let folder = event.folder.as_deref();
            self.started_in = folder.map(Path::to_path_buf);
        }
        match event.what {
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
                if let Some(pending) = self.called(&call, &folder, event.branch.as_deref()) {
                    self.pending.insert(id, pending);
                }
            }
            What::Result {
                call: Some(call),
                failed,
                said,
                ..
            } => {
                if let Some(pending) = self.pending.remove(&call) {
                    self.answered(pending, event.at, failed, &said);
                }
            }
            _ => {}
        }
    }

    fn called(&self, call: &Call, folder: &Path, branch: Option<&str>) -> Option<Pending> {
        let command = call.input["command"]
            .as_str()
            .filter(|_| call.tool == BASH_TOOL);
        let files = match command {
            Some(command) => {
                let written = files_written(command, folder);
                [written.named, written.only_removed].concat()
            }
            None => files_named(call),
        };
        let opens = match command {
            Some(command) => opens_with_gh(command, folder).then_some(Opens::InTheShell),
            None => OPENS_A_PULL_REQUEST
                .iter()
                .any(|name| call.tool.ends_with(name))
                .then_some(Opens::ByATool),
        };
        let started_in = self.started_in.as_deref();
        let here = self.checkouts.top_of(folder, started_in);
        let files: Vec<(String, Option<String>)> = files
            .iter()
            .filter_map(|file| {
                let file = without_dots(&folder.join(file));
                let top = self.checkouts.top_of(file.parent()?, started_in)?;
                let inside = file.strip_prefix(top).ok()?;
                let on = branch.filter(|_| here == Some(top)).and_then(branch_named);
                (!inside.starts_with(OF_GIT)).then(|| (inside.to_string_lossy().into_owned(), on))
            })
            .collect();
        let pending = Pending {
            may_commit: command.is_some_and(may_commit),
            files,
            opens,
        };
        let is_awaited = pending.may_commit || !pending.files.is_empty() || pending.opens.is_some();
        is_awaited.then_some(pending)
    }

    fn answered(&mut self, pending: Pending, at: Timestamp, failed: bool, said: &str) {
        if pending.may_commit {
            let made = told_with_their_branches(said).map(|(branch, commit)| Made {
                at,
                id: commit.id,
                branch: branch_named(branch),
            });
            self.found.made.extend(made);
        }
        if failed {
            return;
        }
        let edits = pending.files.into_iter();
        self.found
            .edits
            .extend(edits.map(|(file, branch)| Edit { at, file, branch }));
        let opened = pull_requests_in(said, self.repositories);
        match pending.opens {
            Some(Opens::InTheShell) => self.found.opened.extend(opened),
            Some(Opens::ByATool) if !said.contains(WAS_THERE_ALREADY) => {
                self.found.opened.extend(opened.first());
            }
            Some(Opens::ByATool) | None => {}
        }
    }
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
            pending: HashMap::new(),
            found: Worked {
                session: written.session.clone(),
                ..Worked::default()
            },
        };
        for path in &written.files {
            let unread = || format!("cannot read the transcript {}", path.display());
            let lines = BufReader::new(File::open(path).with_context(unread)?);
            if written.is_of_codex {
                codex::read(lines, |event| reader.take(event)).with_context(unread)?;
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
