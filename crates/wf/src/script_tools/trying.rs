use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use anyhow::ensure;
use os::RunsWithInput;
use serde::Serialize;
use serde_json::Value;

use super::declaration::Example;
use super::fixture::Fixture;
use super::{LeftOut, Refused, ScriptTool, ScriptTools, name_of};
use crate::cli::TryToolsArgs;
use crate::job::{ended_by_signal, interrupted_by};
use crate::output::{Output, Render};

const LOOKS_FOR_A_SIGNAL_EVERY: Duration = Duration::from_millis(100);
const SHOWN_OF_AN_ANSWER: usize = 300;
const SHOWN_OF_AN_INPUT: usize = 120;

#[derive(Debug, Serialize)]
struct Tried {
    passed: bool,
    examples: Vec<TriedExample>,
    without_example: Vec<String>,
    left_out: Vec<String>,
    interrupted_by: Option<i32>,
}

#[derive(Debug, Clone, Serialize)]
struct TriedExample {
    tool: String,
    example: usize,
    input: Value,
    passed: bool,
    why: Option<String>,
}

struct Ready<'a> {
    tool: &'a ScriptTool,
    number: usize,
    example: &'a Example,
    fixture: Option<Result<Fixture, String>>,
}

impl TriedExample {
    fn line(&self) -> String {
        let input = shortened(&self.input.to_string(), SHOWN_OF_AN_INPUT);
        let of = format!("{} example {} {input}", self.tool, self.example);
        match &self.why {
            None => format!("passed: {of}"),
            Some(why) => format!("failed: {of}: {why}"),
        }
    }
}

impl Render for Tried {
    fn human(&self) -> String {
        let failed = self.examples.iter().filter(|tried| !tried.passed).count();
        let left_out = self
            .left_out
            .iter()
            .map(|left| format!("cannot be used: {left}"));
        let without = self
            .without_example
            .iter()
            .map(|tool| format!("without an example: {tool}"));
        let interrupted = self
            .interrupted_by
            .map(|signal| format!("{}, before every example had ended", interrupted_by(signal)));
        let counted = format!("{} passed, {failed} failed", self.examples.len() - failed);
        left_out
            .chain(without)
            .chain(interrupted)
            .chain([counted])
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Example {
    fn judge(&self, answered: Result<String, Refused>) -> Result<(), String> {
        let (said, what) = match (answered, self.refused) {
            (Ok(answer), false) => (answer, "its answer"),
            (Err(Refused::ByTheDeclaration(why) | Refused::ByTheScript(why)), true) => {
                (why, "its refusal")
            }
            (Ok(answer), true) => {
                return Err(format!(
                    "it was to be refused, and its answer {}",
                    start_of(&answer)
                ));
            }
            (Err(refused), _) => return Err(quoted(&refused.into_words())),
        };
        match &self.contains {
            Some(part) if !said.contains(part) => Err(format!(
                "{what} does not contain {part:?}, and {}",
                start_of(&said)
            )),
            _ => Ok(()),
        }
    }
}

impl Ready<'_> {
    fn answered(&self, checkout: &Path) -> Result<(), String> {
        let input = Value::Object(self.example.input.clone());
        let answered = match &self.fixture {
            None => self.tool.answer(checkout, &BTreeMap::new(), &input),
            Some(Ok(fixture)) => fixture.tool.answer(&fixture.top, &fixture.env, &input),
            Some(Err(why)) => return Err(why.clone()),
        };
        self.example.judge(answered)
    }

    fn tried(&self, checkout: &Path) -> TriedExample {
        let why = self.answered(checkout).err();
        tracing::info!(
            name: "tool_example.ended",
            passed = why.is_none(),
            "tool_example.ended"
        );
        TriedExample {
            tool: self.tool.name.clone(),
            example: self.number,
            input: Value::Object(self.example.input.clone()),
            passed: why.is_none(),
            why,
        }
    }
}

pub(crate) fn try_tools(
    asked: &TryToolsArgs,
    found: &ScriptTools,
    checkout: &Path,
    (runs, ended_by): (&RunsWithInput, &Receiver<i32>),
    out: Output,
) -> anyhow::Result<ExitCode> {
    refuse_unknown(&asked.names, found)?;
    let wanted =
        |name: &str| asked.names.is_empty() || asked.names.iter().any(|asked| asked == name);
    let tools: Vec<&ScriptTool> = found
        .scripts
        .iter()
        .filter(|tool| wanted(&tool.name))
        .collect();
    let ready: Vec<Ready<'_>> = tools
        .iter()
        .flat_map(|tool| {
            let numbered = tool.declared.examples.iter().zip(1..);
            numbered.map(|(example, number)| Ready {
                tool,
                number,
                example,
                fixture: example
                    .folder
                    .as_deref()
                    .map(|folder| Fixture::of(folder, checkout, tool)),
            })
        })
        .collect();
    let (examples, interrupted_by) = all_at_once(&ready, checkout, (runs, ended_by), out)?;
    let without_example: Vec<String> = tools
        .iter()
        .filter(|tool| tool.declared.examples.is_empty())
        .map(|tool| tool.name.clone())
        .collect();
    let left_out: Vec<String> = found
        .left_out
        .iter()
        .filter(|left| wanted(&name_of(&left.file)) || is_a_whole_folder(left))
        .map(LeftOut::to_string)
        .collect();
    let passed = interrupted_by.is_none()
        && left_out.is_empty()
        && examples.iter().all(|tried| tried.passed)
        && (without_example.is_empty() || !asked.require_examples);
    out.show(&Tried {
        passed,
        examples,
        without_example,
        left_out,
        interrupted_by,
    })?;
    Ok(match interrupted_by {
        Some(signal) => ended_by_signal(signal),
        None if passed => ExitCode::SUCCESS,
        None => ExitCode::FAILURE,
    })
}

fn all_at_once(
    ready: &[Ready<'_>],
    checkout: &Path,
    (runs, ended_by): (&RunsWithInput, &Receiver<i32>),
    out: Output,
) -> anyhow::Result<(Vec<TriedExample>, Option<i32>)> {
    let within = tracing::Span::current();
    let mut tried: Vec<Option<TriedExample>> = vec![None; ready.len()];
    let interrupted = std::thread::scope(|scope| {
        let (ends, ended) = channel();
        for (at, example) in ready.iter().enumerate() {
            let (ends, within) = (ends.clone(), &within);
            scope.spawn(move || {
                let span = tracing::info_span!(
                    parent: within,
                    "tool_example",
                    tool = example.tool.name,
                    example = example.number
                );
                let _ = ends.send((at, span.in_scope(|| example.tried(checkout))));
            });
        }
        drop(ends);
        loop {
            if let Ok(signal) = ended_by.try_recv() {
                runs.end_all_and_start_no_more();
                return Ok(Some(signal));
            }
            match ended.recv_timeout(LOOKS_FOR_A_SIGNAL_EVERY) {
                Ok((at, one)) => {
                    let shown = show_line(&one, out);
                    tried[at] = Some(one);
                    if shown.is_err() {
                        runs.end_all_and_start_no_more();
                    }
                    shown?;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return anyhow::Ok(None),
            }
        }
    })?;
    Ok((tried.into_iter().flatten().collect(), interrupted))
}

fn show_line(tried: &TriedExample, out: Output) -> anyhow::Result<()> {
    if out.json {
        return Ok(());
    }
    out.write_as_it_goes(|to| Ok(writeln!(to, "{}", tried.line())?))
}

fn refuse_unknown(names: &[String], found: &ScriptTools) -> anyhow::Result<()> {
    let left_out = found
        .left_out
        .iter()
        .filter(|left| !is_a_whole_folder(left));
    let known: Vec<String> = found
        .scripts
        .iter()
        .map(|tool| tool.name.clone())
        .chain(left_out.map(|left| name_of(&left.file)))
        .collect();
    for name in names {
        ensure!(
            known.contains(name),
            "no script tool is named {name:?}; there are: {}",
            known.join(", ")
        );
    }
    Ok(())
}

fn is_a_whole_folder(left: &LeftOut) -> bool {
    !super::is_a_declaration(&left.file)
}

fn start_of(said: &str) -> String {
    match said.trim().is_empty() {
        true => String::from("is empty"),
        false => format!("starts with {}", quoted(said)),
    }
}

fn quoted(said: &str) -> String {
    format!("{:?}", shortened(said, SHOWN_OF_AN_ANSWER))
}

fn shortened(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}
