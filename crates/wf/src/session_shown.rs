use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;

use lane::{PastSession, SaidOrDid, StepKind, Worker};
use secrets::Secrets;
use serde::Serialize;
use serde_json::Value;
use tracker::UnitId;

const PROMPT_READ_BYTES: u64 = 16 * 1024;
const PROMPT_LINES: usize = 10;
const FAILED_ANSWER_LINES: usize = 5;
const LINE_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, Default)]
pub struct Asked {
    pub attempt: Option<u32>,
    pub step: Option<u32>,
    pub all: bool,
}

pub(crate) fn kind_name(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Session => "session",
        StepKind::Review => "review",
        StepKind::Check => "check",
    }
}

pub fn chosen(
    unit: UnitId,
    ran: Vec<PastSession>,
    asked: Asked,
) -> anyhow::Result<Vec<PastSession>> {
    let Some(last) = ran.last() else {
        anyhow::bail!("unit {unit} has had no session yet");
    };
    let attempt = asked
        .attempt
        .or_else(|| asked.step.is_some().then_some(last.attempt));
    let there_are: Vec<String> = ran
        .iter()
        .map(|ran| {
            let kind = kind_name(ran.kind);
            format!("--attempt {} --step {} ({kind})", ran.attempt, ran.step)
        })
        .collect();
    let mut found: Vec<PastSession> = ran
        .into_iter()
        .filter(|ran| attempt.is_none_or(|attempt| ran.attempt == attempt))
        .filter(|ran| match asked.step {
            Some(step) => ran.step == step,
            None => asked.all || ran.kind == StepKind::Session,
        })
        .collect();
    if !asked.all {
        found.drain(..found.len().saturating_sub(1));
    }
    anyhow::ensure!(
        !found.is_empty(),
        "unit {unit} has no such session: it has {}",
        there_are.join(", ")
    );
    Ok(found)
}

#[derive(Debug, Serialize)]
#[serde(tag = "entry", rename_all = "snake_case")]
enum Entry<'a> {
    Session {
        title: &'a str,
        kind: StepKind,
        provider: &'a str,
        ended: Option<&'a str>,
        output: Option<&'a Path>,
    },
    Prompt {
        file: &'a Path,
        first_lines: Option<String>,
    },
    Said {
        by_subagent: bool,
        text: String,
    },
    Thought {
        by_subagent: bool,
        text: String,
    },
    Call {
        by_subagent: bool,
        tool: &'a str,
        input: String,
    },
    Answer {
        by_subagent: bool,
        tool: &'a str,
        failed: bool,
        text: String,
    },
    Note {
        text: String,
    },
    Report {
        outcome: &'a str,
        text: String,
    },
    Recorded {
        outcome: &'a str,
        text: String,
    },
}

#[derive(Serialize)]
struct EntryOf<'a> {
    unit: i64,
    attempt: u32,
    step: u32,
    #[serde(flatten)]
    entry: &'a Entry<'a>,
}

fn for_a_terminal(text: &str) -> String {
    text.chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .collect()
}

fn indented(text: &str) -> String {
    text.lines().map(|line| format!("  {line}\n")).collect()
}

fn first_lines(text: &str, at_most: usize) -> String {
    let mut lines = text.trim().lines();
    let mut shown: Vec<String> = lines
        .by_ref()
        .take(at_most)
        .map(|line| match line.char_indices().nth(LINE_CHARS) {
            Some((end, _)) => format!("{}…", &line[..end]),
            None => line.to_owned(),
        })
        .collect();
    if lines.next().is_some() {
        shown.push(String::from("…"));
    }
    shown.join("\n")
}

fn value_in_words(value: &Value, between: &str) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| value_in_words(item, between))
            .collect::<Vec<_>>()
            .join(between),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| format!("{name}: {}", value_in_words(value, between)))
            .collect::<Vec<_>>()
            .join(between),
        value => value.to_string(),
    }
}

fn input_in_words(input: &str, between: &str) -> String {
    match serde_json::from_str::<Value>(input) {
        Ok(value) => value_in_words(&value, between),
        Err(_) => input.to_owned(),
    }
}

fn start_of(input: &str) -> String {
    let words: Vec<&str> = input.split_whitespace().collect();
    let line = words.join(" ");
    match line.char_indices().nth(lane::INPUT_START_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

impl Entry<'_> {
    fn is_of_a_call(&self) -> bool {
        matches!(self, Entry::Call { .. } | Entry::Answer { .. })
    }

    fn human(&self, (unit, attempt, step): (i64, u32, u32)) -> String {
        let whose = |by_subagent: &bool| if *by_subagent { "Subagent: " } else { "" };
        match self {
            Entry::Session {
                title,
                kind,
                provider,
                ended,
                output,
            } => {
                let kind = kind_name(*kind);
                let ended = ended.map_or_else(
                    || String::from("no end recorded yet"),
                    |ended| ended.replace('_', " "),
                );
                let output = output.map_or_else(String::new, |output| {
                    format!("Output: {}\n", output.display())
                });
                format!(
                    "=== Unit {unit}, attempt {attempt}, step {step}: {kind} by {provider}, {ended}\n{title}\n{output}"
                )
            }
            Entry::Prompt { file, first_lines } => match first_lines {
                Some(lines) => format!("Prompt: {}\n{}", file.display(), indented(lines)),
                None => format!("Prompt: {} is gone\n", file.display()),
            },
            Entry::Said { by_subagent, text } => {
                format!("{}{}\n", whose(by_subagent), text.trim_end())
            }
            Entry::Thought { by_subagent, text } => {
                format!("{}Thinking: {}\n", whose(by_subagent), text.trim_end())
            }
            Entry::Call {
                by_subagent,
                tool,
                input,
            } => {
                let called = format!("> {}{tool}", whose(by_subagent));
                match input.contains('\n') {
                    _ if input.is_empty() => format!("{called}\n"),
                    true => format!("{called}:\n{}", indented(input)),
                    false => format!("{called}: {input}\n"),
                }
            }
            Entry::Answer {
                by_subagent,
                tool,
                failed,
                text,
            } => {
                let how = if *failed { "failed" } else { "answered" };
                format!("< {}{tool} {how}:\n{}", whose(by_subagent), indented(text))
            }
            Entry::Note { text } => format!("({text})\n"),
            Entry::Report { outcome, text } => {
                format!("Report, {}:\n{text}\n", outcome.replace('_', " "))
            }
            Entry::Recorded { outcome, text } => {
                format!("wf recorded: {}: {text}\n", outcome.replace('_', " "))
            }
        }
    }
}

pub struct Shown<'a> {
    pub to: &'a mut dyn Write,
    pub secrets: &'a Secrets,
    pub json: bool,
    pub whole_calls: bool,
}

struct Of<'s, 'a> {
    shown: &'s mut Shown<'a>,
    step: (i64, u32, u32),
    after_a_call: Option<bool>,
}

impl Of<'_, '_> {
    fn put(&mut self, entry: &Entry<'_>) -> io::Result<()> {
        if self.shown.json {
            let (unit, attempt, step) = self.step;
            let line = serde_json::to_string(&EntryOf {
                unit,
                attempt,
                step,
                entry,
            })?;
            return writeln!(self.shown.to, "{line}");
        }
        let of_a_call = entry.is_of_a_call();
        if self
            .after_a_call
            .is_some_and(|after_a_call| !(after_a_call && of_a_call))
        {
            writeln!(self.shown.to)?;
        }
        self.after_a_call = Some(of_a_call);
        let text = for_a_terminal(&entry.human(self.step));
        self.shown.to.write_all(text.as_bytes())
    }

    fn note(&mut self, text: &str) -> io::Result<()> {
        self.put(&Entry::Note {
            text: text.to_owned(),
        })
    }

    fn hidden(&self, text: &str) -> String {
        self.shown.secrets.hide(text)
    }

    fn conversation(&mut self, mut output: impl BufRead, worker: &dyn Worker) -> io::Result<()> {
        let mut open: BTreeMap<String, String> = BTreeMap::new();
        let (mut line, mut any_line, mut any_entry) = (Vec::new(), false, false);
        while output.read_until(b'\n', &mut line)? > 0 {
            let text = String::from_utf8_lossy(&line);
            let entries = match worker.entries_on(&text) {
                Ok(entries) => entries,
                Err(why) => return self.note(&why),
            };
            if !any_line && jobs::is_cut_note(&text) {
                self.note(text.trim_end())?;
            }
            any_line = true;
            for entry in entries {
                any_entry = true;
                self.said_or_did(entry, &mut open)?;
            }
            line.clear();
        }
        match (any_line, any_entry) {
            (false, _) => self.note("nothing written yet"),
            (true, false) => self.note("no line of the output tells what the session said or did"),
            (true, true) => Ok(()),
        }
    }

    fn said_or_did(
        &mut self,
        entry: lane::SessionEntry,
        open: &mut BTreeMap<String, String>,
    ) -> io::Result<()> {
        let by_subagent = entry.by_subagent;
        match entry.what {
            SaidOrDid::Said(text) => self.put(&Entry::Said {
                by_subagent,
                text: self.hidden(&text),
            }),
            SaidOrDid::Thought(text) => self.put(&Entry::Thought {
                by_subagent,
                text: self.hidden(&text),
            }),
            SaidOrDid::Called { id, call } => {
                if let Some(id) = id
                    && open.insert(id, call.name.clone()).is_some()
                {
                    return Ok(());
                }
                let input = call.input_hiding(self.shown.secrets);
                self.put(&Entry::Call {
                    by_subagent,
                    tool: &call.name,
                    input: match self.shown.whole_calls {
                        true => input_in_words(&input, "\n"),
                        false => start_of(&input_in_words(&input, ", ")),
                    },
                })
            }
            SaidOrDid::Answered { id, failed, answer } => {
                let tool = id.and_then(|id| open.remove(&id));
                if !failed && !self.shown.whole_calls {
                    return Ok(());
                }
                let answer = self.hidden(&answer);
                self.put(&Entry::Answer {
                    by_subagent,
                    tool: tool.as_deref().unwrap_or("a call"),
                    failed,
                    text: match self.shown.whole_calls {
                        true => answer,
                        false => first_lines(&answer, FAILED_ANSWER_LINES),
                    },
                })
            }
        }
    }

    fn prompt(&mut self, file: &Path) -> io::Result<()> {
        let mut start = Vec::new();
        let first_lines = match File::open(file) {
            Ok(prompt) => {
                prompt.take(PROMPT_READ_BYTES).read_to_end(&mut start)?;
                let start = self.hidden(&String::from_utf8_lossy(&start));
                Some(first_lines(&start, PROMPT_LINES))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        self.put(&Entry::Prompt { file, first_lines })
    }

    fn output(&mut self, ran: &PastSession, worker: Option<&dyn Worker>) -> io::Result<()> {
        let Some(output) = &ran.output else {
            return self.note(match ran.by_the_owners_session {
                true => {
                    "a session the owner opened did this step, so wf has no output of it to read"
                }
                false => "no job of this step is recorded, so there is no output to read",
            });
        };
        let file = match File::open(&output.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return self
                    .note("the output was removed, so what was said and done cannot be read");
            }
            Err(error) => return Err(error),
        };
        let Some(worker) = worker else {
            return self.note("no worker of this factory reads this provider's output");
        };
        let written_so_far = file.metadata()?.len();
        self.conversation(BufReader::new(file.take(written_so_far)), worker)
    }
}

impl Shown<'_> {
    pub fn session(
        &mut self,
        title: &str,
        ran: &PastSession,
        worker: Option<&dyn Worker>,
    ) -> io::Result<()> {
        let mut of = Of {
            shown: self,
            step: (ran.unit.0, ran.attempt, ran.step),
            after_a_call: None,
        };
        of.put(&Entry::Session {
            title,
            kind: ran.kind,
            provider: &ran.provider,
            ended: ran.recorded.as_ref().map(|ended| ended.outcome.as_str()),
            output: ran.output.as_ref().map(|output| output.path.as_path()),
        })?;
        if !ran.by_the_owners_session {
            of.prompt(&ran.prompt)?;
        }
        of.output(ran, worker)?;
        if let Some(report) = &ran.submitted {
            let text = of.hidden(&report.text);
            of.put(&Entry::Report {
                outcome: &report.outcome,
                text,
            })?;
        }
        let already_told = ran.submitted.as_ref().map(|report| &report.text);
        if let Some(recorded) = &ran.recorded
            && !recorded.text.is_empty()
            && already_told != Some(&recorded.text)
        {
            let text = of.hidden(&recorded.text);
            of.put(&Entry::Recorded {
                outcome: &recorded.outcome,
                text,
            })?;
        }
        if !self.json {
            writeln!(self.to)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
