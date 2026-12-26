use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde_json::Value;

use super::{FoundBy, resolved};
use crate::first_look::work_tree::WorkTree;
use crate::logging::STATE_DIR_NAME;

const HEAD_LINES: usize = 50;
const HEAD_BYTES: u64 = 1 << 20;
const PULL_REQUEST_LINE: &str = "pr-link";
const WORKTREE_LINE: &str = "worktree-state";

pub(super) struct Candidate {
    pub(super) folder: PathBuf,
    pub(super) directory: PathBuf,
    transcripts: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Said {
    ThisRepository(FoundBy),
    AnotherRepository,
    Nothing,
}

pub(super) struct Repository {
    store: Option<String>,
    on_github: Vec<String>,
    every_remote_is_known: bool,
}

pub(super) fn candidates(
    projects: &Path,
    is_known: impl Fn(&Path) -> bool,
) -> anyhow::Result<Vec<Candidate>> {
    let cannot_list = || {
        format!(
            "cannot list the transcript folders in {}",
            projects.display()
        )
    };
    let entries = match std::fs::read_dir(projects) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(cannot_list)?,
    };
    let mut found = Vec::new();
    for entry in entries {
        let folder = entry.with_context(cannot_list)?.path();
        if !folder.is_dir() || is_known(&folder) {
            continue;
        }
        let mut transcripts = match lane::transcript_files(&folder) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            transcripts => transcripts?,
        };
        transcripts.sort_by_key(|path| path.components().count());
        if let Some(directory) = removed_directory(&folder, &transcripts)? {
            found.push(Candidate {
                folder,
                directory,
                transcripts,
            });
        }
    }
    found.sort_by(|a, b| a.folder.cmp(&b.folder));
    Ok(found)
}

fn removed_directory(folder: &Path, transcripts: &[PathBuf]) -> anyhow::Result<Option<PathBuf>> {
    let is_gone = |directory: &PathBuf| !directory.try_exists().unwrap_or(true);
    let mut of_this_name = None;
    let mut of_another_name = None;
    for transcript in transcripts {
        let Some(directory) =
            directory_in(opened(transcript)?).with_context(|| cannot_read(transcript))?
        else {
            continue;
        };
        let name = lane::project_dir_name(&directory);
        if folder.file_name() != Some(OsStr::new(&name)) {
            of_another_name.get_or_insert(directory);
        } else if is_gone(&directory) {
            of_this_name.get_or_insert(directory);
        } else {
            return Ok(None);
        }
    }
    Ok(of_this_name.or(of_another_name.filter(is_gone)))
}

fn directory_in(transcript: impl BufRead) -> std::io::Result<Option<PathBuf>> {
    let mut head = transcript.take(HEAD_BYTES);
    let mut line = Vec::new();
    for _ in 0..HEAD_LINES {
        line.clear();
        if head.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let directory = serde_json::from_slice::<Value>(&line)
            .ok()
            .and_then(|line| line["cwd"].as_str().map(PathBuf::from));
        if directory.is_some() {
            return Ok(directory);
        }
    }
    Ok(None)
}

fn cannot_read(transcript: &Path) -> String {
    format!("cannot read the transcript {}", transcript.display())
}

fn opened(transcript: &Path) -> anyhow::Result<BufReader<File>> {
    let file = File::open(transcript).with_context(|| cannot_read(transcript))?;
    Ok(BufReader::new(file))
}

fn resolved_as_far_as_it_is_there(directory: &Path) -> Option<PathBuf> {
    directory.ancestors().find_map(|above| {
        let below = directory.strip_prefix(above).ok()?;
        Some(above.canonicalize().ok()?.join(below))
    })
}

impl Candidate {
    pub(super) fn is_in_a_state_dir(&self, state_dir: Option<&Path>) -> bool {
        self.directory
            .components()
            .any(|part| part.as_os_str() == STATE_DIR_NAME)
            || state_dir.is_some_and(|state_dir| {
                self.directory.starts_with(state_dir)
                    || resolved_as_far_as_it_is_there(&self.directory)
                        .is_some_and(|directory| directory.starts_with(state_dir))
            })
    }

    pub(super) fn says(&self, repository: &Repository) -> anyhow::Result<Said> {
        let mut said = Said::Nothing;
        for transcript in &self.transcripts {
            match repository
                .named_in(opened(transcript)?)
                .with_context(|| cannot_read(transcript))?
            {
                Said::Nothing => {}
                Said::AnotherRepository => said = Said::AnotherRepository,
                this => return Ok(this),
            }
        }
        Ok(said)
    }
}

impl Repository {
    pub(super) fn of(checkout: &Path) -> Repository {
        let remotes = lane::github_repositories(checkout, None);
        Repository {
            store: WorkTree::around(&resolved(checkout)).map(|tree| tree.repository),
            every_remote_is_known: !remotes.is_empty() && remotes.iter().all(Option::is_some),
            on_github: remotes.into_iter().flatten().collect(),
        }
    }

    fn named_in(&self, mut transcript: impl BufRead) -> std::io::Result<Said> {
        let mut said = Said::Nothing;
        let mut line = Vec::new();
        loop {
            line.clear();
            if transcript.read_until(b'\n', &mut line)? == 0 {
                return Ok(said);
            }
            match self.named_on(&String::from_utf8_lossy(&line)) {
                Said::Nothing => {}
                Said::AnotherRepository => said = Said::AnotherRepository,
                this => return Ok(this),
            }
        }
    }

    fn named_on(&self, line: &str) -> Said {
        if !line.contains(PULL_REQUEST_LINE) && !line.contains(WORKTREE_LINE) {
            return Said::Nothing;
        }
        let Ok(line) = serde_json::from_str::<Value>(line) else {
            return Said::Nothing;
        };
        let named = match line["type"].as_str() {
            Some(PULL_REQUEST_LINE) => self.by_pull_request(&line),
            Some(WORKTREE_LINE) => line["worktreeSession"]["originalCwd"]
                .as_str()
                .and_then(|original| self.by_original_checkout(original)),
            _ => None,
        };
        named.unwrap_or(Said::Nothing)
    }

    fn by_pull_request(&self, line: &Value) -> Option<Said> {
        let named = line["prRepository"].as_str()?;
        let number = line["prNumber"].as_u64()?;
        match self
            .on_github
            .iter()
            .find(|ours| ours.eq_ignore_ascii_case(named))
        {
            Some(ours) => Some(Said::ThisRepository(FoundBy::PullRequest(format!(
                "{ours}#{number}"
            )))),
            None => self
                .every_remote_is_known
                .then_some(Said::AnotherRepository),
        }
    }

    fn by_original_checkout(&self, original: &str) -> Option<Said> {
        let checkout = Path::new(original);
        if !checkout.is_dir() {
            return None;
        }
        let store = WorkTree::around(checkout)?.repository;
        Some(if *self.store.as_ref()? == store {
            Said::ThisRepository(FoundBy::OriginalCheckout(original.to_owned()))
        } else {
            Said::AnotherRepository
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    struct NeverRead;

    impl Read for NeverRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("read past what was needed"))
        }
    }

    fn then_never_read(text: &str) -> impl BufRead + '_ {
        text.as_bytes().chain(BufReader::new(NeverRead))
    }

    #[test]
    fn a_transcript_is_read_no_further_than_the_line_that_names_its_directory() {
        let head = "{\"type\":\"mode\"}\n{\"type\":\"user\",\"cwd\":\"/w/a\"}\n";
        let found = directory_in(then_never_read(head)).unwrap();
        assert_eq!(found, Some(PathBuf::from("/w/a")));
    }

    #[test]
    fn a_transcript_that_names_no_directory_is_given_up_after_its_head() {
        let many_lines = "{\"type\":\"mode\"}\n".repeat(HEAD_LINES);
        assert_eq!(directory_in(then_never_read(&many_lines)).unwrap(), None);
        let one_long_line = "x".repeat(usize::try_from(HEAD_BYTES).unwrap());
        assert_eq!(directory_in(then_never_read(&one_long_line)).unwrap(), None);
    }

    #[test]
    fn a_transcript_is_searched_no_further_than_its_first_mark_of_this_repository() {
        let repository = Repository {
            store: None,
            on_github: vec![String::from("owner/site")],
            every_remote_is_known: true,
        };
        let link = |named: &str| {
            format!("{{\"type\":\"pr-link\",\"prNumber\":7,\"prRepository\":\"{named}\"}}\n")
        };
        let text = [link("owner/other"), link("Owner/Site")].concat();
        assert_eq!(
            repository.named_in(then_never_read(&text)).unwrap(),
            Said::ThisRepository(FoundBy::PullRequest(String::from("owner/site#7")))
        );
    }
}
