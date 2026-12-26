use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::Context;

use crate::codex;
use crate::event::{Event, What};
use crate::line::Usage;
use crate::read::read;
use crate::reading::edits;
use crate::sessions::OpenedTranscripts;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Worked {
    pub calls_before_the_first_edit: Option<u64>,
    pub tokens: Option<u64>,
    pub lines_not_read: u64,
}

#[derive(Default)]
struct Reading {
    calls: u64,
    calls_before_the_first_edit: Option<u64>,
    tokens: Option<u64>,
    some_tokens_are_unknown: bool,
    of_the_replies: HashMap<String, Option<u64>>,
}

fn all_of(used: &Usage) -> Option<u64> {
    let cached = [
        used.cache_creation_input_tokens,
        used.cache_read_input_tokens,
    ];
    let cached: u64 = cached.into_iter().flatten().sum();
    Some(used.input_tokens? + used.output_tokens? + cached)
}

impl Reading {
    fn spent(&mut self, tokens: Option<u64>) {
        match tokens {
            Some(tokens) => *self.tokens.get_or_insert_default() += tokens,
            None => self.some_tokens_are_unknown = true,
        }
    }

    fn take(&mut self, event: Event, of_a_subagent: bool) {
        match event.what {
            What::Tokens { reply, used, .. } => {
                let used = used.as_ref().and_then(all_of);
                match reply {
                    Some(reply) => {
                        self.of_the_replies.insert(reply, used);
                    }
                    None => self.spent(used),
                }
            }
            What::Call {
                tool, input, cwd, ..
            } if !of_a_subagent && !event.by_subagent => {
                if self.calls_before_the_first_edit.is_none()
                    && edits(&tool, input["command"].as_str(), cwd.as_deref())
                {
                    self.calls_before_the_first_edit = Some(self.calls);
                }
                self.calls += 1;
            }
            _ => {}
        }
    }

    fn worked(mut self, lines_not_read: u64) -> Worked {
        for tokens in std::mem::take(&mut self.of_the_replies).into_values() {
            self.spent(tokens);
        }
        Worked {
            calls_before_the_first_edit: self.calls_before_the_first_edit,
            tokens: self.tokens.filter(|_| !self.some_tokens_are_unknown),
            lines_not_read,
        }
    }
}

fn opened(path: &Path) -> anyhow::Result<BufReader<File>> {
    let file = File::open(path)
        .with_context(|| format!("cannot read the transcript {}", path.display()))?;
    Ok(BufReader::new(file))
}

impl Worked {
    pub(crate) fn in_transcripts(found: &OpenedTranscripts) -> anyhow::Result<Worked> {
        let mut reading = Reading::default();
        let mut lines_not_read = 0;
        for (nth, path) in found.files().enumerate() {
            lines_not_read += read(opened(path)?, |event| reading.take(event, nth > 0))
                .with_context(|| format!("cannot read the transcript {}", path.display()))?;
        }
        Ok(reading.worked(lines_not_read))
    }

    pub(crate) fn in_codex_history(path: &Path) -> anyhow::Result<Worked> {
        let mut reading = Reading::default();
        let not_read = codex::read(opened(path)?, |event| reading.take(event, false))
            .with_context(|| format!("cannot read the transcript {}", path.display()))?;
        Ok(reading.worked(not_read.broken_lines))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::Worked;
    use crate::sessions::OpenedTranscripts;

    fn reply(id: &str, usage: Value, tool: &str) -> String {
        let line = json!({
            "type": "assistant", "uuid": "a-line", "sessionId": "one", "cwd": "/w",
            "timestamp": "2026-01-01T00:00:00Z",
            "message": {"id": id, "model": "a-model", "usage": usage, "content": [
                {"type": "tool_use", "id": id, "name": tool, "input": {"file_path": "/w/a.rs"}}
            ]},
        });
        format!("{line}\n")
    }

    fn used(input: u64, cached: u64, output: u64) -> Value {
        json!({
            "input_tokens": input, "cache_read_input_tokens": cached, "output_tokens": output
        })
    }

    fn worked(own: &str, of_a_subagent: &str) -> Worked {
        let dir = tempfile::tempdir().unwrap();
        let [own_path, subagent] = ["one.jsonl", "agent-1.jsonl"].map(|name| dir.path().join(name));
        std::fs::write(&own_path, own).unwrap();
        std::fs::write(&subagent, of_a_subagent).unwrap();
        Worked::in_transcripts(&OpenedTranscripts {
            session: String::from("one"),
            own: own_path,
            of_its_subagents: vec![subagent],
        })
        .unwrap()
    }

    #[test]
    fn a_reply_counts_once_as_last_written_and_a_subagent_spends_tokens_but_makes_no_call() {
        let own = [
            reply("r1", used(1, 10, 2), "Read"),
            reply("r1", used(1, 10, 5), "Read"),
            reply("r2", used(1, 20, 3), "Edit"),
            reply("r3", used(0, 0, 0), "Edit"),
        ]
        .concat();
        let found = worked(&own, &reply("s1", used(100, 0, 1), "Edit"));
        assert_eq!(found.tokens, Some(16 + 24 + 101));
        assert_eq!(found.calls_before_the_first_edit, Some(2));
    }

    #[test]
    fn tokens_are_unknown_when_one_reply_does_not_say_its_own() {
        let own = reply("r1", used(1, 0, 1), "Read") + &reply("r2", json!({}), "Read");
        let found = worked(&own, "");
        assert_eq!(
            (found.tokens, found.calls_before_the_first_edit),
            (None, None)
        );
    }
}
