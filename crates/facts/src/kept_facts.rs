use std::fs::{File, Metadata};
use std::io::{BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::by_session::{OfASession, count, remove};
use crate::check::NamedChecks;
use crate::codex;
use crate::facts::{DerivedAs, Facts, Source};
use crate::harness::Fingerprint;
use crate::kept::Place;
use crate::read::{end_of_the_last_line, read_lines};
use crate::reading::{ReadSoFar, Reading};

const COMPARED_AT_EACH_END_BYTES: u64 = 16 << 10;

pub const SESSION_FACTS: Place = Place {
    name: "session-facts",
    path: KeptFacts::FOLDER,
    holds: "what facts list and facts show say of each session, with how far its transcript was read and the names and folders of checks not answered by then",
    typed_by_a_person: false,
    count: count::<KeptFacts>,
    remove: remove::<KeptFacts>,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    length: u64,
    written: Timestamp,
    inode: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct ReadTo {
    offset: u64,
    ends: Option<Fingerprint>,
    broken_lines: u64,
    so_far: ReadSoFar,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct KeptFacts {
    pub facts: Facts,
    pub started_in: Option<PathBuf>,
    pub transcript: PathBuf,
    seen: Seen,
    read_to: Value,
}

pub struct UpToDate {
    pub kept: KeptFacts,
    pub was_opened: bool,
}

impl OfASession for KeptFacts {
    const FOLDER: &'static str = "session-facts";

    fn session(&self) -> &str {
        &self.facts.session
    }

    fn first(&self) -> Option<Timestamp> {
        self.facts.first_event
    }

    fn last(&self) -> Option<Timestamp> {
        self.facts.last_event
    }
}

impl Seen {
    fn of(about: &Metadata) -> anyhow::Result<Seen> {
        Ok(Seen {
            length: about.len(),
            written: Timestamp::try_from(about.modified()?)?,
            inode: about.ino(),
        })
    }
}

fn ends_before(file: &mut File, offset: u64) -> std::io::Result<Fingerprint> {
    let compared = offset.min(COMPARED_AT_EACH_END_BYTES);
    let mut ends = [Vec::new(), Vec::new()];
    for (from, end) in [0, offset - compared].into_iter().zip(&mut ends) {
        file.seek(SeekFrom::Start(from))?;
        file.by_ref().take(compared).read_to_end(end)?;
    }
    Ok(Fingerprint::over(ends))
}

impl KeptFacts {
    pub fn of_a_deleted_transcript(self) -> KeptFacts {
        KeptFacts {
            facts: Facts {
                read_from: Source::DeletedTranscript,
                ..self.facts
            },
            ..self
        }
    }

    fn read_to_in(self, file: &mut File, seen: &Seen) -> std::io::Result<Option<ReadTo>> {
        if seen.inode != self.seen.inode || seen.length <= self.seen.length {
            return Ok(None);
        }
        let Ok(read_to) = serde_json::from_value::<ReadTo>(self.read_to) else {
            return Ok(None);
        };
        let is_as_it_was = read_to.ends == Some(ends_before(file, read_to.offset)?);
        Ok(is_as_it_was.then_some(read_to))
    }
}

pub fn bring_up_to_date(
    known: Option<KeptFacts>,
    session: &str,
    transcript: &Path,
    named: &NamedChecks,
) -> anyhow::Result<Option<UpToDate>> {
    let unread = || format!("cannot read the transcript {}", transcript.display());
    let about = match std::fs::metadata(transcript) {
        Err(error) if is_gone(&error) => return Ok(None),
        about => about.with_context(unread)?,
    };
    let seen = Seen::of(&about).with_context(unread)?;
    let known = known.filter(|known| {
        known.transcript == transcript && known.facts.derived_as == DerivedAs::now(named)
    });
    let known = match known {
        Some(kept) if kept.seen == seen => {
            return Ok(Some(UpToDate {
                kept,
                was_opened: false,
            }));
        }
        known => known,
    };
    let file = match File::open(transcript) {
        Err(error) if is_gone(&error) => return Ok(None),
        file => file.with_context(unread)?,
    };
    let kept = read_on(known, file, session, transcript, named).with_context(unread)?;
    Ok(Some(UpToDate {
        kept,
        was_opened: true,
    }))
}

pub fn is_gone(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

fn read_on(
    known: Option<KeptFacts>,
    mut file: File,
    session: &str,
    transcript: &Path,
    named: &NamedChecks,
) -> anyhow::Result<KeptFacts> {
    let seen = Seen::of(&file.metadata()?)?;
    let before = match known {
        Some(known) => known.read_to_in(&mut file, &seen)?,
        None => None,
    };
    if before.is_none() {
        file.rewind()?;
        if let Some(meta) = codex::meta_in(&file)? {
            file.rewind()?;
            let lines = BufReader::new(file).take(seen.length);
            return Ok(KeptFacts {
                facts: codex::facts_of(session, lines, named)?,
                started_in: Some(meta.cwd),
                transcript: transcript.to_path_buf(),
                seen,
                read_to: Value::Null,
            });
        }
    }
    let before = before.unwrap_or_default();
    let offset = end_of_the_last_line(&mut file, before.offset, seen.length)?;
    file.seek(SeekFrom::Start(before.offset))?;
    let mut lines = BufReader::new(file);
    let mut reading = Reading::going_on(named, before.so_far);
    let whole_lines = lines.by_ref().take(offset - before.offset);
    let broken_lines = before.broken_lines + read_lines(whole_lines, |seen| reading.see(seen))?;
    let so_far = reading.so_far().clone();
    let line_under_way = lines.by_ref().take(seen.length - offset);
    let broken_yet = read_lines(line_under_way, |seen| reading.see(seen))?;
    let started_in = reading.so_far().started_in().map(Path::to_path_buf);
    let read_to = ReadTo {
        offset,
        ends: Some(ends_before(&mut lines.into_inner(), offset)?),
        broken_lines,
        so_far,
    };
    Ok(KeptFacts {
        facts: reading.facts(session, broken_lines + broken_yet),
        started_in,
        transcript: transcript.to_path_buf(),
        seen,
        read_to: serde_json::to_value(read_to)?,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::{Path, PathBuf};

    use serde_json::{Value, json};

    use super::{KeptFacts, UpToDate, bring_up_to_date};
    use crate::check::NamedChecks;
    use crate::facts::Facts;

    struct Written {
        dir: tempfile::TempDir,
    }

    impl Written {
        fn new() -> Written {
            Written {
                dir: tempfile::tempdir().unwrap(),
            }
        }

        fn path(&self) -> PathBuf {
            self.dir.path().join("one.jsonl")
        }

        fn grows(&self, text: &[u8]) {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.path())
                .unwrap()
                .write_all(text)
                .unwrap();
        }

        fn read(&self, known: Option<KeptFacts>) -> UpToDate {
            read_as(known, &self.path(), &named(&["make", "check"]))
        }
    }

    fn named(command: &[&str]) -> NamedChecks {
        NamedChecks::new([command.iter().map(ToString::to_string).collect()])
    }

    fn read_as(known: Option<KeptFacts>, path: &Path, named: &NamedChecks) -> UpToDate {
        bring_up_to_date(known, "one", path, named)
            .unwrap()
            .unwrap()
    }

    fn from_disk(kept: &KeptFacts) -> KeptFacts {
        serde_json::from_slice(&serde_json::to_vec(kept).unwrap()).unwrap()
    }

    fn fresh(text: &[u8]) -> Facts {
        let written = Written::new();
        written.grows(text);
        written.read(None).kept.facts
    }

    fn calls(id: &str, tool: &str, input: &Value) -> Value {
        json!({"type": "assistant", "message": {
            "id": format!("reply-{id}"), "model": "a-model", "stop_reason": "tool_use",
            "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]
        }})
    }

    fn answered(id: &str, failed: bool, said: &str) -> Value {
        json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": said}
        ]}, "toolUseResult": {"stdout": said, "stderr": "", "interrupted": false}})
    }

    fn lines() -> Vec<String> {
        let run_check = "mcp__wf__run_check";
        let gate = json!({"check": "gate"});
        let gate_in = json!({"check": "gate", "directory": "/w/tree"});
        let running = "the check gate is still running";
        let mut lines: Vec<String> = [
            json!({"type": "user", "message": {"content": "greet"}}),
            calls("c1", "Bash", &json!({"command": "make check"})),
            answered("c1", false, "fine"),
            calls("c2", run_check, &gate),
            answered(
                "c2",
                false,
                &format!("About the work tree /w/tree.\n{running}"),
            ),
            calls("c3", run_check, &gate_in),
            answered(
                "c3",
                false,
                "About the work tree /w/tree.\nthe check gate passed.",
            ),
            calls("c4", "Edit", &json!({"file_path": "/w/a.txt"})),
            answered("c4", true, "no such text"),
            calls("c5", run_check, &gate),
            calls("c6", "Bash", &json!({"command": "make check"})),
            json!({"type": "user", "message": {"content": "go on"}}),
            calls("c7", "mcp__wf__submit", &json!({"outcome": "done"})),
            answered("c7", false, "recorded"),
        ]
        .into_iter()
        .enumerate()
        .map(|(n, mut line)| {
            line["uuid"] = json!(format!("line-{n}"));
            line["sessionId"] = json!("one");
            line["entrypoint"] = json!("cli");
            line["cwd"] = json!("/w");
            line["timestamp"] = json!(format!("2026-01-01T00:00:{n:02}Z"));
            format!("{line}\n")
        })
        .collect();
        lines.insert(3, String::from("{broken\n"));
        lines
    }

    #[test]
    fn facts_read_in_two_parts_are_those_of_one_read_wherever_the_first_part_ended() {
        let lines = lines();
        let text = lines.concat();
        let whole = fresh(text.as_bytes());
        let mut start = 0;
        for line in &lines {
            for end in [start, start + line.len() / 2, start + line.len() - 1] {
                let (first, second) = text.as_bytes().split_at(end);
                let written = Written::new();
                written.grows(first);
                let before = written.read(None).kept;
                assert_eq!(before.facts, fresh(first), "the first {end} bytes");
                written.grows(second);
                let after = written.read(Some(from_disk(&before)));
                assert!(after.was_opened);
                assert_eq!(after.kept.facts, whole, "going on after {end} bytes");
            }
            start += line.len();
        }
    }

    #[test]
    fn facts_read_line_by_line_are_those_of_one_read_and_an_unchanged_transcript_is_not_opened() {
        let written = Written::new();
        let mut known = None;
        for line in lines() {
            written.grows(line.as_bytes());
            let now = written.read(known);
            assert!(now.was_opened);
            known = Some(from_disk(&now.kept));
        }
        let again = written.read(known);
        assert!(!again.was_opened);
        assert_eq!(again.kept.facts, fresh(lines().concat().as_bytes()));
    }

    #[test]
    fn only_what_was_appended_is_read() {
        let written = Written::new();
        let filler = format!("{}\n", " ".repeat(64 << 10));
        let [first, second] = [&lines()[..6], &lines()[6..]].map(<[String]>::concat);
        written.grows(filler.as_bytes());
        written.grows(first.as_bytes());
        written.grows(filler.as_bytes());
        let before = written.read(None).kept;
        let text = std::fs::read_to_string(written.path()).unwrap();
        let changed_in_the_middle = text.replacen("\"Bash\"", "\"Edit\"", 1);
        std::fs::write(written.path(), changed_in_the_middle).unwrap();
        written.grows(second.as_bytes());
        let after = written.read(Some(before)).kept.facts;
        assert_eq!(after, fresh(lines().concat().as_bytes()));
    }

    #[test]
    fn a_transcript_written_shorter_or_replaced_by_a_longer_one_is_read_anew() {
        let all = lines();
        let of_another = |lines: &[String]| lines.concat().replace("a-model", "b-model");
        for replaced_in_place in [true, false] {
            for now in [of_another(&all[..4]), of_another(&all)] {
                let written = Written::new();
                written.grows(all[..8].concat().as_bytes());
                let before = written.read(None).kept;
                if !replaced_in_place {
                    std::fs::rename(written.path(), written.dir.path().join("moved")).unwrap();
                }
                std::fs::write(written.path(), &now).unwrap();
                let after = written.read(Some(before)).kept.facts;
                assert_eq!(after, fresh(now.as_bytes()));
            }
        }
    }

    #[test]
    fn a_codex_history_is_opened_only_when_it_changed_and_then_has_the_facts_of_a_fresh_read() {
        let line = |kind: &str, payload: Value| {
            let at = "2026-01-01T00:00:00Z";
            format!(
                "{}\n",
                json!({"timestamp": at, "type": kind, "payload": payload})
            )
        };
        let answer = "a secret answer";
        let first = [
            line(
                "session_meta",
                json!({"id": "one", "cwd": "/w", "source": "cli"}),
            ),
            line(
                "event_msg",
                json!({"type": "item_completed", "item": {
                    "type": "AgentMessage", "phase": "final_answer",
                    "content": [{"type": "Text", "text": answer}],
                }}),
            ),
        ]
        .concat();
        let second = line(
            "event_msg",
            json!({"type": "item_completed", "item": {
                "type": "CommandExecution", "id": "1", "command": ["zsh", "-lc", "make check"],
                "cwd": "/w", "status": "completed", "exit_code": 0,
            }}),
        );
        let written = Written::new();
        written.grows(first.as_bytes());
        let before = written.read(None).kept;
        assert_eq!(before.facts.app, "codex");
        assert_eq!(before.started_in.as_deref(), Some(Path::new("/w")));
        assert!(!serde_json::to_string(&before).unwrap().contains(answer));
        let again = written.read(Some(from_disk(&before)));
        assert!(!again.was_opened);
        assert_eq!(again.kept.facts, before.facts);
        written.grows(second.as_bytes());
        let after = written.read(Some(again.kept));
        assert!(after.was_opened);
        assert_eq!(after.kept.facts.calls, Some(1));
        assert_eq!(after.kept.facts, fresh((first + &second).as_bytes()));
    }

    #[test]
    fn a_check_the_factory_names_only_now_is_counted_in_a_transcript_read_before() {
        let written = Written::new();
        written.grows(lines().concat().as_bytes());
        let before = read_as(None, &written.path(), &named(&["make", "tests"])).kept;
        let after = written.read(Some(before));
        assert!(after.was_opened);
        assert_eq!(after.kept.facts, fresh(lines().concat().as_bytes()));
    }

    #[test]
    fn facts_derived_another_way_have_another_derivation() {
        let facts = serde_json::to_value(fresh(lines().concat().as_bytes())).unwrap();
        assert_eq!(
            facts,
            json!({
                "session": "one",
                "started_by": "person",
                "app": "claude-code",
                "models": ["a-model"],
                "first_event": "2026-01-01T00:00:00Z",
                "last_event": "2026-01-01T00:00:13Z",
                "calls": 7,
                "failed_calls": 1,
                "edits": 1,
                "checks": {"run": 4, "passed": 2, "failed": 0, "unknown": 2},
                "guards": null,
                "guides": null,
                "harness": null,
                "ended": "after_an_answer",
                "read_from": "transcript",
                "broken_lines": 1,
                "unknown_items": 0,
                "formats": [{
                    "version": null,
                    "new_kinds_of_line": {},
                    "new_kinds_of_block": {},
                    "lines_without_a_field": {"assistant.message.usage": 7},
                    "unreadable_lines": 1,
                    "unknown": ["tokens"],
                }],
                "derived_as": {"derivation": 2, "named_checks": "84623888d3c58c6b"},
            }),
            "the same transcript gives other facts than before: raise DERIVATION in crates/facts/src/facts.rs, so that kept facts are derived again, and then change what is expected here"
        );
    }
}
