use std::path::Path;
use std::process::Command;

use py_to_rs_factory::{Recording, SOURCES};
use serde::{Deserialize, Serialize};
use wf::anyhow::{self, Context, bail};
use wf::{
    Ask, Check, Cx, Gathered, Outcome, PreviousRefusal, Rebase, Refusal, Run, RunCheck, Said,
    SignedDuration, Stop, Unit, Verdict, Workspace,
};

use crate::compare::{IF_WRITTEN, module_and_function, usable_recording};
use crate::record::{RECORDED, file_name};

pub const KIND: &str = "port";
pub const PAYLOAD_EXAMPLE: &str = r#"{"function":"catalogue.text_key:text_key"}"#;

const ROUNDS: usize = 3;
const COMPARISON: &str = "comparison";
const WRITTEN: &str = "port written";
const GATHERED_SOURCE: &str = "original.md";
const GATHERED_RECORDING: &str = "recording.txt";
const GATHERED_LAST_TRY: &str = "last_try.rs";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Payload {
    pub function: String,
}

struct Wanted {
    module: String,
    function: String,
}

pub struct Committed<'a> {
    tree: &'a Path,
    commit: &'a str,
}

impl Committed<'_> {
    pub fn landed(workspace: &Workspace) -> Committed<'_> {
        Committed {
            tree: &workspace.path,
            commit: &workspace.base,
        }
    }

    pub fn git(&self, args: &[&str]) -> anyhow::Result<String> {
        let output = Command::new("git")
            .args(args)
            .current_dir(self.tree)
            .output()
            .context("git")?;
        if !output.status.success() {
            bail!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        String::from_utf8(output.stdout).with_context(|| format!("git {}", args.join(" ")))
    }

    fn read_if_there(&self, path: &str) -> anyhow::Result<Option<String>> {
        if self
            .git(&["ls-tree", "--name-only", self.commit, "--", path])?
            .is_empty()
        {
            return Ok(None);
        }
        self.git(&["cat-file", "blob", &format!("{}:{path}", self.commit)])
            .map(Some)
    }

    fn read(&self, path: &str) -> anyhow::Result<String> {
        self.read_if_there(path)?
            .with_context(|| format!("{} holds no {path}", self.commit))
    }
}

impl Wanted {
    fn original(&self) -> String {
        format!("{}:{}", self.module, self.function)
    }

    fn port(&self) -> String {
        port_path(&self.original())
    }

    fn recording(&self) -> String {
        recording_path(&self.original())
    }

    fn read_recording(&self, landed: &Committed<'_>) -> anyhow::Result<(String, Recording)> {
        let path = self.recording();
        let written = landed.read(&path).map_err(|error| format!("{error:#}"));
        let recording = usable_recording(
            written.as_deref().map_err(String::as_str),
            Path::new(&path),
            &self.original(),
            Path::new(SOURCES),
        )
        .context("a port is proven by the recording committed on the branch it lands on")?;
        Ok((written.unwrap_or_default(), recording))
    }

    fn source(&self, landed: &Committed<'_>) -> anyhow::Result<String> {
        let (_, recording) = self.read_recording(landed)?;
        let module = self.module.replace('.', "/");
        let own = [format!("{module}.py"), format!("{module}/__init__.py")]
            .into_iter()
            .find(|path| recording.files.contains_key(path))
            .with_context(|| {
                format!(
                    "{} names no Python file of the module {}",
                    self.recording(),
                    self.module
                )
            })?;
        let own_path = format!("{SOURCES}/{own}");
        let code = landed.read(&own_path)?;
        let mut said = format!(
            "# The original, `{}` in {own_path}\n\n````python\n{}\n````\n",
            self.function,
            code.trim_end()
        );
        let others: Vec<String> = recording
            .files
            .keys()
            .filter(|path| **path != own)
            .map(|path| format!("- {SOURCES}/{path}\n"))
            .collect();
        if !others.is_empty() {
            said.push_str(&format!(
                "\nThe files of the library it imports, directly or through another:\n\n{}",
                others.concat()
            ));
        }
        Ok(said)
    }

    fn checks(&self) -> Result<[RunCheck; 2], Stop> {
        let this = this_factory()?;
        let port = self.port();
        let written = [
            "sh",
            "-c",
            r#"test -f "$0" && ! test -h "$0" || { echo "there is no plain file at $0: write the port there"; exit 1; }"#,
            &port,
        ];
        let compare = [
            &this,
            "compare",
            &self.original(),
            "--library",
            SOURCES,
            "--port",
            &port,
            "--recording",
            &self.recording(),
            &format!("--{IF_WRITTEN}"),
        ];
        Ok([check(WRITTEN, &written), check(COMPARISON, &compare)])
    }

    fn prompt(&self, unit: &Unit) -> String {
        let Wanted { function, .. } = self;
        let context = match unit.body.trim() {
            "" => String::new(),
            body => format!("\n\n{body}"),
        };
        format!(
            "Port the Python function `{}` to Rust in {}. Change no other file.{context}\n\nThe gathered {GATHERED_SOURCE} holds its source, and {GATHERED_RECORDING} holds what it answers: one line for each input, its arguments separated by tabs, then => and the answer. The recording is a sample. Port what the source does for every input, not only the recorded ones.\n\n- The file holds `pub fn {function}` with the arguments in the same order, and whatever else it needs. It uses the standard library only, in edition 2024.\n- An argument is &str or String for str, an integer type for int, f64 for float, bool for bool, and Option of one of these where it can be None. The answer uses the same types, and () for None.\n- A function that can raise answers Result<_, &'static str>. The Err is the exception's type, such as Err(\"ValueError\"). Its message is not compared.\n\nThe check `{COMPARISON}` builds the port, asks it every recorded input and shows where its answer differs from the original's.",
            self.original(),
            self.port(),
        )
    }
}

pub fn port_path(original: &str) -> String {
    format!("ports/{}.rs", file_name(original))
}

pub fn recording_path(original: &str) -> String {
    format!("{RECORDED}/{}", file_name(original))
}

pub fn this_factory() -> Result<String, Stop> {
    wf::executable()
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| Stop::ObserveFailed {
            name: String::from("the factory's own path"),
            why: error.to_string(),
        })
}

fn check(name: &str, command: &[&str]) -> RunCheck {
    RunCheck {
        name: name.to_owned(),
        command: command.iter().map(|word| String::from(*word)).collect(),
        time_limit: SignedDuration::from_mins(10),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
    }
}

pub fn port(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let Payload { function: named } = unit.payload()?;
    let wanted = match module_and_function(&named) {
        Ok((module, function)) => Wanted { module, function },
        Err(why) => {
            return Ok(Outcome::Cant {
                why: format!("the payload names the function {named:?}: {why}"),
            });
        }
    };
    let mut workspace = cx.workspace()?;
    let mut last_try = None;
    match cx.rebase_onto_tip(&workspace)? {
        Rebase::Onto { head, onto } => {
            workspace.head = head;
            workspace.base = onto;
        }
        Rebase::Conflict { onto } => {
            let ran = cx.run(&workspace, start_again_at(&onto))?;
            if !ran.succeeded() {
                return Ok(Outcome::HandedBack {
                    why: format!("the work tree could not start again at {onto}: {}", ran.how),
                });
            }
            last_try = Some(std::mem::replace(&mut workspace.head, onto.clone()));
            workspace.base = onto;
        }
    }
    let mut read_first = gathered(cx, &workspace, &wanted)?;
    let mut prompt = wanted.prompt(unit);
    if let Some(commit) = last_try {
        prompt.push_str("\n\nWhat the last try committed conflicts with what has landed since, so the work tree is at the branch's tip again, without it.");
        let wrote = cx.gather(&workspace, GATHERED_LAST_TRY, |workspace| {
            Committed {
                tree: &workspace.path,
                commit: &commit,
            }
            .read_if_there(&wanted.port())
            .map(Option::unwrap_or_default)
            .map_err(shown)
        })?;
        if wrote.bytes() > 0 {
            prompt.push_str(&format!(
                " The gathered {GATHERED_LAST_TRY} holds the port it wrote."
            ));
            read_first.push(wrote);
        }
    }
    let may_run = wanted.checks()?;
    let mut gate = vec![Check::may_change([wanted.port()])?];
    gate.extend(may_run.iter().cloned().map(Check::Run));
    let mut feedback = cx
        .previous_refusal()?
        .map_or_else(String::new, |previous| refused(&previous));
    for _ in 0..ROUNDS {
        let ask = Ask {
            prompt: format!("{prompt}{feedback}"),
            time_limit: SignedDuration::from_mins(30),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: may_run.to_vec(),
            may_start: Vec::new(),
            read_first: read_first.clone(),
            worker: None,
            continues: None,
            silent_after: None,
        };
        let candidate = match cx.session_until_settled(&workspace, &ask, 2)? {
            Said::Done { candidate, .. } => candidate,
            Said::Cant { why, .. } => return Ok(Outcome::Cant { why }),
            Said::Needs { question, .. } => return Ok(Outcome::Needs { question }),
            Said::HandsBack { why, .. }
            | Said::Waits { report: why, .. }
            | Said::Lost { how: why } => return Ok(Outcome::HandedBack { why }),
            Said::Silent => {
                return Ok(Outcome::HandedBack {
                    why: String::from("the session ended without submitting"),
                });
            }
        };
        match cx.check(&workspace, &candidate, &gate)? {
            Verdict::Pass(checked) => {
                return Ok(Outcome::HandedOff(cx.hand_off(&workspace, checked, &gate)?));
            }
            Verdict::Fail(findings) => {
                feedback = format!("\n\nThe last try did not pass: {findings}");
            }
            Verdict::NoVerdict { check, why } => {
                return Ok(Outcome::HandedBack {
                    why: format!("{check} gave no verdict: {why}"),
                });
            }
        }
    }
    Ok(Outcome::Needs {
        question: format!(
            "{ROUNDS} rounds gave no port of {} that passes. Try again, or leave it unported?{feedback}",
            wanted.original()
        ),
    })
}

pub fn start_again_at(tip: &str) -> Run {
    Run {
        name: String::from("start again at the tip"),
        command: ["git", "reset", "-q", "--hard", tip]
            .map(String::from)
            .to_vec(),
        time_limit: SignedDuration::from_mins(2),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

pub fn shown(error: anyhow::Error) -> String {
    format!("{error:#}")
}

fn gathered(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    wanted: &Wanted,
) -> Result<Vec<Gathered>, Stop> {
    Ok(vec![
        cx.gather(workspace, GATHERED_SOURCE, |workspace| {
            wanted.source(&Committed::landed(workspace)).map_err(shown)
        })?,
        cx.gather(workspace, GATHERED_RECORDING, |workspace| {
            wanted
                .read_recording(&Committed::landed(workspace))
                .map(|(written, _)| written)
                .map_err(shown)
        })?,
    ])
}

fn refused(previous: &PreviousRefusal) -> String {
    match &previous.refusal {
        Refusal::Failed(findings) => {
            format!("\n\nThe last try did not pass when it was landed: {findings}")
        }
        other => format!("\n\nThe last try did not land: {}.", other.describe()),
    }
}
