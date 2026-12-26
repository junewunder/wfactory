use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;

use crate::claude::{KeptCall, TRANSCRIPT_EXTENSION, parse_kept_transcript};
use crate::clock::Clock;
use crate::owner_calls::CallsWanted;
use crate::session::ToolCall;
use crate::t3::Copied;
use crate::tools::SUBMIT_TOOL;

const WAIT_FOR_ITS_SUBMIT_TO_BE_WRITTEN: SignedDuration = SignedDuration::from_millis(200);
const MOST_WAITS_FOR_ITS_SUBMIT: usize = 10;
const SUBAGENTS_DIR: &str = "subagents";
const SUBAGENTS_FILE_PREFIX: &str = "agent-";
const ABOUT_A_SUBAGENT_EXTENSION: &str = "meta.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentCalls {
    pub id: String,
    pub agent_type: Option<String>,
    pub calls: Vec<ToolCall>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentNotCopied {
    pub subagent: Option<String>,
    pub why: String,
}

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
    let (mut copied, seen) = own_calls(&transcript, wanted)?;
    add_calls_of_subagents(&mut copied, seen, projects, session, wanted);
    Ok((transcript, copied))
}

fn unreadable(path: &Path, error: &std::io::Error) -> TranscriptNotCopied {
    TranscriptNotCopied::Unreadable {
        path: path.to_path_buf(),
        why: error.to_string(),
    }
}

fn kept_calls(transcript: &Path) -> Result<Vec<KeptCall>, TranscriptNotCopied> {
    let bytes = std::fs::read(transcript).map_err(|error| unreadable(transcript, &error))?;
    Ok(parse_kept_transcript(&String::from_utf8_lossy(&bytes)).calls)
}

fn calls_wanted(kept: Vec<KeptCall>, wanted: &CallsWanted) -> (Vec<ToolCall>, Vec<String>) {
    let mut calls = Vec::new();
    let mut not_understood = Vec::new();
    for kept in kept {
        match kept.at {
            Some(at) if wanted.include(at) => calls.push(kept.call),
            Some(_) => {}
            None => not_understood.push(format!("a {} call with no timestamp", kept.call.name)),
        }
    }
    (calls, not_understood)
}

type SeenIds = HashSet<String>;

fn own_calls(
    transcript: &Path,
    wanted: &CallsWanted,
) -> Result<(Copied, SeenIds), TranscriptNotCopied> {
    let kept = kept_calls(transcript)?;
    let seen = kept.iter().filter_map(|kept| kept.id.clone()).collect();
    let (calls, not_understood) = calls_wanted(kept, wanted);
    let copied = Copied {
        calls,
        not_understood,
        ..Copied::default()
    };
    Ok((copied, seen))
}

fn add_calls_of_subagents(
    copied: &mut Copied,
    mut seen: SeenIds,
    projects: &Path,
    session: &str,
    wanted: &CallsWanted,
) {
    let SubagentFiles { files, not_listed } = subagent_files(projects, session);
    copied.subagents_not_copied.extend(not_listed);
    for SubagentFile { id, path } in files {
        let mut kept = match kept_calls(&path) {
            Ok(kept) => kept,
            Err(why) => {
                copied.subagents_not_copied.push(SubagentNotCopied {
                    subagent: Some(id),
                    why: why.to_string(),
                });
                continue;
            }
        };
        kept.retain(|kept| kept.id.clone().is_none_or(|call| seen.insert(call)));
        let (calls, not_understood) = calls_wanted(kept, wanted);
        copied.not_understood.extend(
            not_understood
                .into_iter()
                .map(|what| format!("{what} by the subagent {id}")),
        );
        if !calls.is_empty() {
            copied.of_subagents.push(SubagentCalls {
                agent_type: about_subagent(&path).and_then(|about| about.agent_type),
                id,
                calls,
            });
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentFile {
    pub id: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentTranscript {
    pub id: String,
    pub agent_type: Option<String>,
    pub path: PathBuf,
}

#[derive(Debug, Default)]
pub struct SubagentTranscripts {
    pub found: Vec<SubagentTranscript>,
    pub some_not_listed: bool,
}

pub fn subagent_transcripts(projects: &Path, session: &str) -> SubagentTranscripts {
    let SubagentFiles { files, not_listed } = subagent_files(projects, session);
    SubagentTranscripts {
        found: files
            .into_iter()
            .map(|SubagentFile { id, path }| SubagentTranscript {
                agent_type: about_subagent(&path).and_then(|about| about.agent_type),
                id,
                path,
            })
            .collect(),
        some_not_listed: !not_listed.is_empty(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentFiles {
    pub files: Vec<SubagentFile>,
    pub not_listed: Vec<SubagentNotCopied>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AboutSubagent {
    pub agent_type: Option<String>,
    pub description: Option<String>,
    pub started_by_call: Option<String>,
    pub started_by_agent: Option<String>,
    pub depth: u64,
}

pub fn subagent_files(projects: &Path, session: &str) -> SubagentFiles {
    let mut found = SubagentFiles::default();
    let mut folders: Vec<PathBuf> = std::fs::read_dir(projects)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|project| project.path().join(session).join(SUBAGENTS_DIR))
        .filter(|folder| folder.is_dir())
        .collect();
    while let Some(folder) = folders.pop() {
        let listed = std::fs::read_dir(&folder).and_then(Iterator::collect::<Result<Vec<_>, _>>);
        let entries = match listed {
            Ok(entries) => entries,
            Err(error) => {
                found.not_listed.push(SubagentNotCopied {
                    subagent: None,
                    why: unreadable(&folder, &error).to_string(),
                });
                continue;
            }
        };
        for entry in entries {
            let path = entry.path();
            if let Some(id) = subagent_of(&path) {
                found.files.push(SubagentFile { id, path });
            } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            }
        }
    }
    found.files.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

fn subagent_of(path: &Path) -> Option<String> {
    path.file_name()?
        .to_str()?
        .strip_prefix(SUBAGENTS_FILE_PREFIX)?
        .strip_suffix(TRANSCRIPT_EXTENSION)?
        .strip_suffix('.')
        .map(str::to_owned)
}

pub fn about_subagent(transcript: &Path) -> Option<AboutSubagent> {
    let about = std::fs::read(transcript.with_extension(ABOUT_A_SUBAGENT_EXTENSION)).ok()?;
    let about: Value = serde_json::from_slice(&about).ok()?;
    let told = |field: &str| about[field].as_str().map(str::to_owned);
    Some(AboutSubagent {
        agent_type: told("agentType"),
        description: told("description"),
        started_by_call: told("toolUseId"),
        started_by_agent: told("parentAgentId"),
        depth: about["spawnDepth"].as_u64().unwrap_or(1),
    })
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
    let projects = projects.ok_or(TranscriptNotCopied::NoProjectsDir)?;
    let transcript = newest_transcript_of(projects, session)?;
    let (mut copied, mut seen) = own_calls(&transcript, &wanted)?;
    for _ in 0..MOST_WAITS_FOR_ITS_SUBMIT {
        if ends_with_its_submit(&copied) {
            break;
        }
        clock.sleep(WAIT_FOR_ITS_SUBMIT_TO_BE_WRITTEN);
        (copied, seen) = own_calls(&transcript, &wanted)?;
    }
    if copied.calls.is_empty() {
        return Err(TranscriptNotCopied::NoCalls {
            transcript,
            not_understood: copied.not_understood,
        });
    }
    add_calls_of_subagents(&mut copied, seen, projects, session, &wanted);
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

    fn subagents_file(transcript: &Path, name: &str, lines: &str) -> PathBuf {
        let path = transcript
            .with_extension("")
            .join("subagents")
            .join(format!("{name}.jsonl"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, lines).unwrap();
        path
    }

    fn call_with_id(id: &str, tool: &str) -> String {
        json!({
            "type": "assistant", "timestamp": "2026-01-02T03:05:00Z",
            "message": {"content": [{"type": "tool_use", "id": id, "name": tool, "input": {}}]}
        })
        .to_string()
    }

    fn of_subagents(copied: &Copied) -> Vec<(&str, Option<&str>, Vec<&str>)> {
        copied
            .of_subagents
            .iter()
            .map(|subagent| {
                let names = subagent.calls.iter().map(|call| call.name.as_str());
                let agent_type = subagent.agent_type.as_deref();
                (subagent.id.as_str(), agent_type, names.collect())
            })
            .collect()
    }

    #[test]
    fn each_subagents_calls_in_time_are_copied_once_apart_from_the_sessions_own() {
        let projects = tempfile::tempdir().unwrap();
        let transcript = transcript_in(
            projects.path(),
            "-w",
            &[
                call_with_id("launch", "Agent"),
                call("mcp__wf__submit", Some(SUBMITTED)),
            ],
        );
        let explorer = subagents_file(
            &transcript,
            "agent-a1",
            &format!(
                "{}\n{}\n{}\n",
                call("Glob", Some("2026-01-02T02:59:59Z")),
                call("Grep", Some(TAKEN)),
                call("Bash", Some("2026-01-02T03:10:00.001Z")),
            ),
        );
        std::fs::write(
            explorer.with_extension("meta.json"),
            json!({"agentType": "Explore", "description": "a prompt"}).to_string(),
        )
        .unwrap();
        subagents_file(
            &transcript,
            "agent-b2",
            &format!(
                "{}\n{}\n",
                call_with_id("launch", "Agent"),
                call_with_id("its own", "Read"),
            ),
        );
        subagents_file(
            &transcript,
            "workflows/wf_1/agent-c3",
            &call_with_id("nested", "Edit"),
        );
        subagents_file(
            &transcript,
            "workflows/wf_1/journal",
            &call_with_id("no subagent's", "Write"),
        );

        let clock = VirtualClock::new(at(SUBMITTED));
        let copied = copied(&clock, projects.path()).unwrap();
        assert_eq!(names(&copied), ["Agent", "mcp__wf__submit"]);
        assert_eq!(
            of_subagents(&copied),
            [
                ("a1", Some("Explore"), vec!["Grep"]),
                ("b2", None, vec!["Read"]),
                ("c3", None, vec!["Edit"]),
            ]
        );
        assert_eq!(copied.subagents_not_copied, []);
        assert_eq!(copied.not_understood, [""; 0]);
    }

    #[test]
    fn a_subagent_still_writing_is_copied_to_its_last_whole_line_and_one_unreadable_is_named() {
        let projects = tempfile::tempdir().unwrap();
        let transcript = transcript_in(
            projects.path(),
            "-w",
            &[call("mcp__wf__submit", Some(SUBMITTED))],
        );
        let cut = &call_with_id("cut", "Edit")[..60];
        subagents_file(
            &transcript,
            "agent-writing",
            &format!("{}\n{cut}", call_with_id("whole", "Read")),
        );
        let unreadable = subagents_file(&transcript, "agent-broken", "");
        std::fs::remove_file(&unreadable).unwrap();
        std::fs::create_dir(&unreadable).unwrap();

        let clock = VirtualClock::new(at(SUBMITTED));
        let copied = copied(&clock, projects.path()).unwrap();
        assert_eq!(names(&copied), ["mcp__wf__submit"]);
        assert_eq!(of_subagents(&copied), [("writing", None, vec!["Read"])]);
        let [not_copied] = copied.subagents_not_copied.as_slice() else {
            panic!("not one warning: {:?}", copied.subagents_not_copied);
        };
        assert_eq!(not_copied.subagent.as_deref(), Some("broken"));
        assert!(
            not_copied.why.contains("agent-broken.jsonl"),
            "{not_copied:?}"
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
