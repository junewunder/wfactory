use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use jiff::Timestamp;
use secrets::Secrets;
use serde_json::Value;

use crate::session::ToolCall;

pub const STREAM_END_BYTES: u64 = 1 << 20;
pub const INPUT_START_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestCall {
    pub call: ToolCall,
    pub called_at: Option<Timestamp>,
    pub open: bool,
    pub earlier_open: usize,
}

pub fn start_of_input(call: &ToolCall, secrets: &Secrets) -> String {
    let hidden = call.input_to_keep(secrets);
    let words: Vec<&str> = hidden
        .split(|letter: char| letter.is_whitespace() || letter.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    let line = words.join(" ");
    match line.char_indices().nth(INPUT_START_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

struct Made {
    id: Option<String>,
    call: ToolCall,
    at: Option<Timestamp>,
    open: bool,
}

#[derive(Default)]
pub(crate) struct CallsMade(Vec<Made>);

impl CallsMade {
    pub(crate) fn opened(&mut self, id: Option<&str>, call: ToolCall, at: Option<Timestamp>) {
        self.0.push(Made {
            id: id.map(str::to_owned),
            call,
            at,
            open: true,
        });
    }

    pub(crate) fn ended(&mut self, id: &str) -> bool {
        let made = self
            .0
            .iter_mut()
            .rfind(|made| made.id.as_deref() == Some(id));
        made.map(|made| made.open = false).is_some()
    }

    pub(crate) fn all_ended(&mut self) {
        for made in &mut self.0 {
            made.open = false;
        }
    }

    pub(crate) fn latest(mut self) -> Option<LatestCall> {
        let last = self.0.pop()?;
        Some(LatestCall {
            call: last.call,
            called_at: last.at,
            open: last.open,
            earlier_open: self.0.iter().filter(|made| made.open).count(),
        })
    }
}

pub(crate) fn events_at_the_end(output: &Path) -> Vec<Value> {
    File::open(output)
        .and_then(|mut file| whole_lines_at_the_end(&mut file, STREAM_END_BYTES))
        .unwrap_or_default()
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect()
}

fn whole_lines_at_the_end(
    stream: &mut (impl Read + Seek),
    at_most: u64,
) -> std::io::Result<Vec<u8>> {
    let length = stream.seek(SeekFrom::End(0))?;
    let from = length.saturating_sub(at_most);
    stream.seek(SeekFrom::Start(from))?;
    let mut read = Vec::new();
    stream.take(at_most).read_to_end(&mut read)?;
    let after_a_line_end = |end: usize| end + 1;
    let ends = read
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, after_a_line_end);
    read.truncate(ends);
    if from > 0 {
        let starts = read
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(0, after_a_line_end);
        read.drain(..starts);
    }
    Ok(read)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read, Seek, SeekFrom};
    use std::path::Path;

    use secrets::Secrets;
    use serde_json::{Value, json};

    use super::{
        INPUT_START_CHARS, LatestCall, STREAM_END_BYTES, start_of_input, whole_lines_at_the_end,
    };
    use crate::{ClaudeCode, Codex, Script, ToolCall, Worker};

    const CALLED_AT: &str = "2026-12-01T10:00:00Z";

    struct Counted<R> {
        stream: R,
        read: u64,
    }

    impl<R: Read> Read for Counted<R> {
        fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
            let read = self.stream.read(into)?;
            self.read += read as u64;
            Ok(read)
        }
    }

    impl<R: Seek> Seek for Counted<R> {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.stream.seek(to)
        }
    }

    fn latest(worker: &dyn Worker, stream: &str) -> Option<LatestCall> {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), stream).unwrap();
        worker.latest_call(file.path())
    }

    fn lines(events: &[Value]) -> String {
        events.iter().map(|event| format!("{event}\n")).collect()
    }

    fn claude_calls(id: &str, command: &str) -> Value {
        json!({
            "type": "assistant",
            "timestamp": CALLED_AT,
            "message": { "content": [
                { "type": "tool_use", "id": id, "name": "Bash", "input": { "command": command } },
            ] },
        })
    }

    fn claude_answers(id: &str) -> Value {
        json!({
            "type": "user",
            "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": "ok" }] },
        })
    }

    fn codex_item(event: &str, id: &str) -> Value {
        json!({ "type": event, "item": { "id": id, "type": "command_execution", "command": "make" } })
    }

    #[test]
    fn claude_codes_last_call_is_open_until_its_own_answer_and_counts_those_before_it_still_open() {
        let claude = ClaudeCode::new("m");
        let calls = [claude_calls("a", "make"), claude_calls("b", "make test")];
        let found = latest(&claude, &lines(&calls)).unwrap();
        assert_eq!(found.call.input, "make test");
        assert_eq!(found.called_at, Some(CALLED_AT.parse().unwrap()));
        assert!(found.open);
        assert_eq!(found.earlier_open, 1);

        let answered = lines(&calls) + &lines(&[claude_answers("b")]);
        let found = latest(&claude, &answered).unwrap();
        assert_eq!(found.call.input, "make test");
        assert_eq!((found.open, found.earlier_open), (false, 1));
    }

    #[test]
    fn a_half_written_last_line_changes_nothing() {
        let claude = ClaudeCode::new("m");
        let whole = lines(&[claude_calls("a", "make")]);
        let before = latest(&claude, &whole);
        assert!(before.is_some());
        for next in [claude_answers("a"), claude_calls("b", "make test")] {
            let next = next.to_string();
            for written in [1, next.len() / 2, next.len()] {
                let found = latest(&claude, &format!("{whole}{}", &next[..written]));
                assert_eq!(found, before, "{written} bytes of {next}");
            }
        }
        assert_eq!(latest(&claude, "{\"type\":\"assi"), None);
        assert_eq!(latest(&claude, ""), None);
    }

    #[test]
    fn codex_names_its_last_item_and_gives_no_time_as_its_stream_has_none() {
        let codex = Codex::new("m");
        let started = codex_item("item.started", "1");
        let found = latest(&codex, &lines(std::slice::from_ref(&started))).unwrap();
        assert_eq!(
            (found.call.name.as_str(), found.call.input.as_str()),
            ("Bash", "make")
        );
        assert_eq!((found.open, found.called_at), (true, None));

        for ends in [
            codex_item("item.completed", "1"),
            json!({ "type": "turn.completed" }),
        ] {
            let found = latest(&codex, &lines(&[started.clone(), ends])).unwrap();
            assert!(!found.open, "{found:?}");
        }
        let only_its_end = latest(&codex, &lines(&[codex_item("item.completed", "2")])).unwrap();
        assert!(!only_its_end.open);
    }

    #[test]
    fn a_worker_that_cannot_name_tools_names_none() {
        let script = Script { command: vec![] };
        assert_eq!(latest(&script, &lines(&[claude_calls("a", "make")])), None);
        assert_eq!(
            ClaudeCode::new("m").latest_call(Path::new("/nowhere")),
            None
        );
    }

    #[test]
    fn a_stream_of_50_mb_costs_no_more_to_read_than_its_end() {
        let line = format!("{}\n", "x".repeat(999));
        let mut stream = line.repeat(50_000);
        stream.push_str("the last line\n");
        let mut counted = Counted {
            stream: Cursor::new(stream.into_bytes()),
            read: 0,
        };
        let read = whole_lines_at_the_end(&mut counted, STREAM_END_BYTES).unwrap();
        assert!(read.ends_with(b"the last line\n"));
        assert!(
            read.split(|byte| *byte == b'\n')
                .all(|line| [0, 13, 999].contains(&line.len())),
            "the line the read starts in the middle of is left out"
        );
        assert_eq!(counted.read, STREAM_END_BYTES);
    }

    #[test]
    fn the_start_of_an_input_is_one_short_line_with_its_secrets_hidden() {
        let of = |input: String| {
            let call = ToolCall {
                name: String::from("Bash"),
                input,
                ..ToolCall::default()
            };
            let secrets = Secrets::of_env_files(["TOKEN=synthetic-value-9137\n"]);
            start_of_input(&call, &secrets)
        };
        assert_eq!(
            of(String::from("make \\\n\t\u{1b}[31m all")),
            "make \\ [31m all"
        );
        let hidden = of(String::from("curl -d synthetic-value-9137 localhost"));
        assert!(!hidden.contains("9137"), "{hidden}");
        let long = of("é".repeat(INPUT_START_CHARS + 1));
        assert_eq!(long.chars().count(), INPUT_START_CHARS + 1);
        assert!(long.ends_with('…'), "{long}");
    }
}
