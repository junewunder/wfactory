use std::fmt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use jiff::{SignedDuration, Timestamp};

use crate::claude::{TRANSCRIPT_EXTENSION, parse_kept_transcript};
use crate::clock::Clock;
use crate::owner_calls::CallsWanted;
use crate::t3::Copied;
use crate::tools::SUBMIT_TOOL;

const WAIT_FOR_ITS_SUBMIT_TO_BE_WRITTEN: SignedDuration = SignedDuration::from_millis(200);
const MOST_WAITS_FOR_ITS_SUBMIT: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptNotCopied {
    NoProjectsDir,
    NoTranscript {
        projects: PathBuf,
        session: String,
    },
    Unreadable {
        path: PathBuf,
        why: String,
    },
    NoCalls {
        transcript: PathBuf,
        not_understood: Vec<String>,
    },
}

impl fmt::Display for TranscriptNotCopied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TranscriptNotCopied::NoProjectsDir => write!(
                f,
                "neither {} nor HOME is set, so Claude Code's transcripts cannot be found",
                crate::claude::CONFIG_DIR_VAR
            ),
            TranscriptNotCopied::NoTranscript { projects, session } => write!(
                f,
                "no folder in {} has the transcript {session}.{TRANSCRIPT_EXTENSION}: Claude Code may keep it elsewhere now",
                projects.display()
            ),
            TranscriptNotCopied::Unreadable { path, why } => {
                write!(f, "{} could not be read: {why}", path.display())
            }
            TranscriptNotCopied::NoCalls {
                transcript,
                not_understood,
            } => {
                write!(
                    f,
                    "Claude Code's transcript {} has no call wf can read while the session held the unit, though it made at least its submit: the session may have gone on under another id, or the format may have changed",
                    transcript.display()
                )?;
                if !not_understood.is_empty() {
                    write!(f, ": {}", not_understood.join(", "))?;
                }
                Ok(())
            }
        }
    }
}

pub fn newest_transcript_of(
    projects: &Path,
    session: &str,
) -> Result<PathBuf, TranscriptNotCopied> {
    let file = format!("{session}.{TRANSCRIPT_EXTENSION}");
    let folders = std::fs::read_dir(projects).map_err(|error| TranscriptNotCopied::Unreadable {
        path: projects.to_path_buf(),
        why: error.to_string(),
    })?;
    folders
        .filter_map(Result::ok)
        .map(|folder| folder.path().join(&file))
        .filter_map(|path| {
            let about = std::fs::metadata(&path).ok()?;
            let written = about.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((written, path))
        })
        .max()
        .map(|(_, path)| path)
        .ok_or_else(|| TranscriptNotCopied::NoTranscript {
            projects: projects.to_path_buf(),
            session: session.to_owned(),
        })
}

pub(crate) fn calls_in_transcript(
    projects: Option<&Path>,
    session: &str,
    wanted: &CallsWanted,
) -> Result<(PathBuf, Copied), TranscriptNotCopied> {
    let projects = projects.ok_or(TranscriptNotCopied::NoProjectsDir)?;
    let transcript = newest_transcript_of(projects, session)?;
    let copied = calls_of(&transcript, wanted)?;
    Ok((transcript, copied))
}

fn calls_of(transcript: &Path, wanted: &CallsWanted) -> Result<Copied, TranscriptNotCopied> {
    let bytes = std::fs::read(transcript).map_err(|error| TranscriptNotCopied::Unreadable {
        path: transcript.to_path_buf(),
        why: error.to_string(),
    })?;
    let mut copied = Copied::default();
    for kept in parse_kept_transcript(&String::from_utf8_lossy(&bytes)).calls {
        match kept.at {
            Some(at) if wanted.include(at) => copied.calls.push(kept.call),
            Some(_) => {}
            None => copied
                .not_understood
                .push(format!("a {} call with no timestamp", kept.call.name)),
        }
    }
    Ok(copied)
}

fn ends_with_its_submit(copied: &Copied) -> bool {
    copied
        .calls
        .last()
        .is_some_and(|call| call.name.rsplit("__").next() == Some(SUBMIT_TOOL))
}

pub fn session_calls(
    clock: &dyn Clock,
    projects: Option<&Path>,
    session: &str,
    from: Timestamp,
    to: Timestamp,
) -> Result<Copied, TranscriptNotCopied> {
    let wanted = CallsWanted::between(from, to);
    let (transcript, mut copied) = calls_in_transcript(projects, session, &wanted)?;
    for _ in 0..MOST_WAITS_FOR_ITS_SUBMIT {
        if ends_with_its_submit(&copied) {
            break;
        }
        clock.sleep(WAIT_FOR_ITS_SUBMIT_TO_BE_WRITTEN);
        copied = calls_of(&transcript, &wanted)?;
    }
    if copied.calls.is_empty() {
        return Err(TranscriptNotCopied::NoCalls {
            transcript,
            not_understood: copied.not_understood,
        });
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use jiff::Timestamp;
    use serde_json::json;

    use super::{TranscriptNotCopied, newest_transcript_of, session_calls};
    use crate::clock::{Clock, VirtualClock};
    use crate::t3::Copied;

    const SESSION: &str = "00000000-0000-4000-8000-000000000002";
    const TAKEN: &str = "2026-01-02T03:00:00Z";
    const SUBMITTED: &str = "2026-01-02T03:10:00Z";

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn call(tool: &str, at: Option<&str>) -> String {
        json!({
            "type": "assistant", "timestamp": at,
            "message": {"content": [{"type": "tool_use", "name": tool, "input": {}}]}
        })
        .to_string()
    }

    fn transcript_in(projects: &Path, folder: &str, lines: &[String]) -> PathBuf {
        let folder = projects.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{SESSION}.jsonl"));
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
        path
    }

    fn copied(clock: &VirtualClock, projects: &Path) -> Result<Copied, TranscriptNotCopied> {
        session_calls(clock, Some(projects), SESSION, at(TAKEN), at(SUBMITTED))
    }

    fn names(copied: &Copied) -> Vec<&str> {
        copied.calls.iter().map(|call| call.name.as_str()).collect()
    }

    #[test]
    fn only_the_calls_from_the_steps_start_to_the_submission_are_copied() {
        let projects = tempfile::tempdir().unwrap();
        transcript_in(
            projects.path(),
            "-w",
            &[
                call("mcp__wf__take", Some("2026-01-02T02:59:59.999Z")),
                call("Read", Some(TAKEN)),
                call("Edit", None),
                call("mcp__wf__submit", Some(SUBMITTED)),
                call("Bash", Some("2026-01-02T03:10:00.001Z")),
            ],
        );
        let clock = VirtualClock::new(at(SUBMITTED));
        let copied = copied(&clock, projects.path()).unwrap();
        assert_eq!(names(&copied), ["Read", "mcp__wf__submit"]);
        assert_eq!(copied.not_understood, ["a Edit call with no timestamp"]);
        assert_eq!(clock.now(), at(SUBMITTED), "nothing was left to wait for");
    }

    #[test]
    fn a_submit_not_yet_written_to_the_transcript_is_waited_for_and_only_so_long() {
        let projects = tempfile::tempdir().unwrap();
        let path = transcript_in(projects.path(), "-w", &[call("Read", Some(TAKEN))]);
        let clock = VirtualClock::new(at(SUBMITTED));
        assert_eq!(names(&copied(&clock, projects.path()).unwrap()), ["Read"]);

        clock.on_sleep(move |_| {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            writeln!(file, "{}", call("mcp__wf__submit", Some(SUBMITTED))).unwrap();
        });
        assert_eq!(
            names(&copied(&clock, projects.path()).unwrap()),
            ["Read", "mcp__wf__submit"]
        );
    }

    #[test]
    fn of_two_folders_with_the_sessions_transcript_the_one_last_written_is_read() {
        let projects = tempfile::tempdir().unwrap();
        let newest = transcript_in(projects.path(), "-w-a-subdirectory", &[]);
        let copied_earlier = transcript_in(projects.path(), "-w-worktree", &[]);
        std::fs::File::open(copied_earlier)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            newest_transcript_of(projects.path(), SESSION).unwrap(),
            newest
        );
    }

    #[test]
    fn a_transcript_missing_unreadable_or_with_no_call_in_time_says_why() {
        let projects = tempfile::tempdir().unwrap();
        let clock = VirtualClock::new(at(SUBMITTED));
        assert_eq!(
            session_calls(&clock, None, SESSION, at(TAKEN), at(SUBMITTED)),
            Err(TranscriptNotCopied::NoProjectsDir)
        );
        assert!(matches!(
            copied(&clock, &projects.path().join("absent")),
            Err(TranscriptNotCopied::Unreadable { .. })
        ));
        assert!(matches!(
            copied(&clock, projects.path()),
            Err(TranscriptNotCopied::NoTranscript { .. })
        ));
        let path = transcript_in(projects.path(), "-w", &[call("Read", None)]);
        let no_calls = copied(&clock, projects.path()).unwrap_err().to_string();
        assert!(
            no_calls.ends_with("a Read call with no timestamp"),
            "{no_calls}"
        );
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(matches!(
            copied(&clock, projects.path()),
            Err(TranscriptNotCopied::Unreadable { .. })
        ));
    }
}
