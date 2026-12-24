use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use py_to_rs_factory::{Case, Recording, SOURCES, written_input};
use serde::{Deserialize, Serialize};
use wf::anyhow::{self, Context, bail};
use wf::{
    Ask, Check, Cx, Findings, Gathered, Outcome, PreviousRefusal, Ran, Rebase, Refusal, Run,
    RunCheck, Said, SignedDuration, Stop, Unit, Verdict, Workspace,
};

use crate::compare::{
    FOUND, IF_WRITTEN, LIBRARY_AT, SEED, module_and_function, seed_shown_in, usable_recording,
};
use crate::keep_found::{INPUT, KEEP_FOUND, PORT_AT};
use crate::record::{RECORDED, file_name};

pub const KIND: &str = "port";
pub const PAYLOAD_EXAMPLE: &str = r#"{"function":"catalogue.text_key:text_key"}"#;

const ROUNDS: usize = 3;
const COMPARISON: &str = "comparison";
const WRITTEN: &str = "port written";
const FOUND_HELD: &str = "found cases held";
const FOUND_COMPARISON: &str = "found cases";
const DRAWN_COMPARISON: &str = "drawn comparison";
const CHECKED_COMMIT: &str = "HEAD";
const DRAWN_SEED: &str = "the seed drawn for this candidate";
const FOUND_BEFORE: &str = "the cases found before";
const KEPT: &str = "the cases kept";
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

#[derive(Serialize, Deserialize)]
struct Kept {
    cases: Option<Vec<String>>,
    said: String,
}

struct Refused<'a> {
    seed: u64,
    port_at: &'a str,
}

pub struct Committed<'a> {
    pub tree: &'a Path,
    pub commit: &'a str,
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

    pub fn read_if_there(&self, path: &str) -> anyhow::Result<Option<String>> {
        if self
            .git(&["ls-tree", "--name-only", self.commit, "--", path])?
            .is_empty()
        {
            return Ok(None);
        }
        self.git(&["cat-file", "blob", &format!("{}:{path}", self.commit)])
            .map(Some)
    }

    pub fn unpack(&self, folder: &str, into: &Path) -> anyhow::Result<PathBuf> {
        let stays_inside = |part| matches!(part, Component::Normal(_) | Component::CurDir);
        if !Path::new(folder).components().all(stays_inside) {
            bail!("{folder} is not a path in the repo: write it from the repo's root, such as src");
        }
        let packed = into.join("committed.tar");
        let output = format!("--output={}", packed.display());
        self.git(&[
            "archive",
            "--format=tar",
            &output,
            self.commit,
            "--",
            folder,
        ])?;
        let unpacked = Command::new("tar")
            .arg("-xf")
            .arg(&packed)
            .arg("-C")
            .arg(into)
            .output()
            .context("tar")?;
        if !unpacked.status.success() {
            bail!(
                "tar could not unpack {folder} of {}: {}",
                self.commit,
                String::from_utf8_lossy(&unpacked.stderr).trim()
            );
        }
        Ok(into.join(folder))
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

    fn found(&self) -> String {
        format!("{FOUND}/{}", file_name(&self.original()))
    }

    fn found_in(&self, commits: &[Committed<'_>]) -> anyhow::Result<Option<Vec<String>>> {
        let mut inputs: Option<Vec<String>> = None;
        for committed in commits {
            let Some(written) = committed.read_if_there(&self.found())? else {
                continue;
            };
            let inputs = inputs.get_or_insert_default();
            for case in written.lines().filter_map(Case::read) {
                let input = written_input(&case.input);
                if !inputs.contains(&input) {
                    inputs.push(input);
                }
            }
        }
        Ok(inputs)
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

    fn compare(&self, name: &str, asked: &[&str]) -> Result<RunCheck, Stop> {
        let mut command = vec![
            this_factory()?,
            String::from("compare"),
            self.original(),
            String::from("--library"),
            String::from(SOURCES),
            String::from("--port"),
            self.port(),
        ];
        command.extend(asked.iter().map(|word| String::from(*word)));
        command.push(format!("--{IF_WRITTEN}"));
        Ok(check(name, command))
    }

    fn compare_asking_the_original(&self, name: &str, asked: &[&str]) -> Result<RunCheck, Stop> {
        let library_at = format!("--{LIBRARY_AT}");
        let committed: [&str; 2] = [&library_at, CHECKED_COMMIT];
        self.compare(name, &[&committed, asked].concat())
    }

    fn checks(&self, found: Option<&[String]>) -> Result<Vec<RunCheck>, Stop> {
        let written = [
            "sh",
            "-c",
            r#"test -f "$0" && ! test -h "$0" || { echo "there is no plain file at $0: write the port there"; exit 1; }"#,
            &self.port(),
        ];
        let mut checks = vec![
            check(WRITTEN, written.map(String::from).to_vec()),
            self.compare(COMPARISON, &["--recording", &self.recording()])?,
        ];
        if let Some(cases) = found {
            let held = [
                "sh",
                "-c",
                r#"test -f "$0" && ! test -h "$0" || { echo "there is no plain file at $0: put it back"; exit 1; }
for kept; do grep -qxF -e "$kept" -- "$0" || { printf '%s no longer holds this case, so put it back:\n%s\n' "$0" "$kept"; exit 1; }; done"#,
                &self.found(),
            ];
            let held = held.into_iter().map(String::from);
            checks.push(check(
                FOUND_HELD,
                held.chain(cases.iter().cloned()).collect(),
            ));
            checks.push(
                self.compare_asking_the_original(FOUND_COMPARISON, &["--found", &self.found()])?,
            );
        }
        Ok(checks)
    }

    fn keep(
        &self,
        cx: &mut Cx<'_>,
        workspace: &Workspace,
        inputs: &[String],
        refused: Option<&Refused<'_>>,
    ) -> Result<Result<Kept, String>, Stop> {
        let mut command = vec![
            this_factory()?,
            String::from(KEEP_FOUND),
            self.original(),
            String::from("--library"),
            String::from(SOURCES),
            format!("--{LIBRARY_AT}"),
            workspace.base.clone(),
            format!("--{FOUND}"),
            self.found(),
        ];
        for input in inputs {
            command.extend([format!("--{INPUT}"), input.clone()]);
        }
        if let Some(Refused { seed, port_at }) = refused {
            command.extend([
                format!("--{SEED}"),
                seed.to_string(),
                String::from("--port"),
                self.port(),
                format!("--{PORT_AT}"),
                String::from(*port_at),
            ]);
        }
        let ran = cx.run(workspace, run("keep the found cases", command))?;
        let printed = |ran: &Ran| ran.output_tail().map_err(|error| error.to_string());
        if !ran.succeeded() {
            let printed = cx.observe(workspace, KEPT, |_| printed(&ran))?;
            return Ok(Err(format!(
                "the found cases could not be kept ({}): {}",
                ran.how,
                printed.trim()
            )));
        }
        let kept = cx.observe(workspace, KEPT, |workspace| {
            let path = workspace.path.join(self.found());
            let cases = match path.try_exists() {
                Ok(false) => None,
                _ => Some(
                    std::fs::read_to_string(&path)
                        .map_err(|error| format!("{}: {error}", path.display()))?
                        .lines()
                        .map(String::from)
                        .collect(),
                ),
            };
            Ok::<_, String>(Kept {
                cases,
                said: printed(&ran)?,
            })
        })?;
        Ok(Ok(kept))
    }

    fn about_the_found(&self, kept: &Kept) -> String {
        match kept.cases {
            None => String::new(),
            Some(_) => format!(
                "\n\n{} holds inputs an earlier port got wrong, each with the original's answer. It lands with the port, so leave it as it is. The check `{FOUND_COMPARISON}` asks the port each of them.",
                self.found()
            ),
        }
    }

    fn prompt(&self, unit: &Unit) -> String {
        let Wanted { function, .. } = self;
        let context = match unit.body.trim() {
            "" => String::new(),
            body => format!("\n\n{body}"),
        };
        format!(
            "Port the Python function `{}` to Rust in {}. Change no other file.{context}\n\nThe gathered {GATHERED_SOURCE} holds its source, and {GATHERED_RECORDING} holds what it answers: one line for each input, its arguments separated by tabs, then => and the answer. The recording is a sample. Port what the source does for every input, not only the recorded ones: once you have submitted, the port is also asked inputs drawn only then.\n\n- The file holds `pub fn {function}` with the arguments in the same order, and whatever else it needs. It uses the standard library only, in edition 2024.\n- An argument is &str or String for str, an integer type for int, f64 for float, bool for bool, and Option of one of these where it can be None. The answer uses the same types, and () for None.\n- A function that can raise answers Result<_, &'static str>. The Err is the exception's type, such as Err(\"ValueError\"). Its message is not compared.\n\nThe check `{COMPARISON}` builds the port, asks it every recorded input and shows where its answer differs from the original's.",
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

fn random_seed() -> std::io::Result<u64> {
    let mut bytes = [0; 8];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(u64::from_ne_bytes(bytes))
}

fn check(name: &str, command: Vec<String>) -> RunCheck {
    RunCheck {
        name: name.to_owned(),
        command,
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
    let handed_in = workspace.head.clone();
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
    let previous = cx.previous_refusal()?;
    let found_before = cx.observe(&workspace, FOUND_BEFORE, |workspace| {
        let landed = Committed::landed(workspace);
        let handed_in = Committed {
            commit: &handed_in,
            ..landed
        };
        wanted.found_in(&[landed, handed_in]).map_err(shown)
    })?;
    let refused_seed = previous
        .as_ref()
        .and_then(|previous| match &previous.refusal {
            Refusal::Failed(findings) if findings.check == DRAWN_COMPARISON => {
                seed_shown_in(&findings.output_tail)
            }
            _ => None,
        });
    let refused_at_landing = refused_seed.map(|seed| Refused {
        seed,
        port_at: &handed_in,
    });
    let mut kept = Kept {
        cases: None,
        said: String::new(),
    };
    if found_before.is_some() || refused_at_landing.is_some() {
        let inputs = found_before.unwrap_or_default();
        kept = match wanted.keep(cx, &workspace, &inputs, refused_at_landing.as_ref())? {
            Ok(kept) => kept,
            Err(why) => return Ok(Outcome::HandedBack { why }),
        };
    }
    let mut feedback = previous.map_or_else(String::new, |previous| refused(&previous, &kept));
    for _ in 0..ROUNDS {
        let may_run = wanted.checks(kept.cases.as_deref())?;
        let mut may_change = vec![wanted.port()];
        if kept.cases.is_some() {
            may_change.push(wanted.found());
        }
        let ask = Ask {
            prompt: format!("{prompt}{}{feedback}", wanted.about_the_found(&kept)),
            time_limit: SignedDuration::from_mins(30),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: may_run.clone(),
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
        let seed = cx.observe(&workspace, DRAWN_SEED, |_| random_seed())?;
        let mut gate = vec![Check::may_change(may_change)?];
        gate.extend(may_run.into_iter().map(Check::Run));
        gate.push(Check::Run(wanted.compare_asking_the_original(
            DRAWN_COMPARISON,
            &[&format!("--{SEED}"), &seed.to_string()],
        )?));
        match cx.check(&workspace, &candidate, &gate)? {
            Verdict::Pass(checked) => {
                return Ok(Outcome::HandedOff(cx.hand_off(&workspace, checked, &gate)?));
            }
            Verdict::Fail(findings) => {
                let refused = (findings.check == DRAWN_COMPARISON).then_some(Refused {
                    seed,
                    port_at: candidate.commit(),
                });
                if refused.is_some() || kept.cases.is_some() {
                    let inputs = inputs_of(kept.cases.as_deref().unwrap_or_default());
                    kept = match wanted.keep(cx, &workspace, &inputs, refused.as_ref())? {
                        Ok(kept) => kept,
                        Err(why) => return Ok(Outcome::HandedBack { why }),
                    };
                }
                feedback = format!("\n\nThe last try did not pass: {}", told(&findings, &kept));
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
    let command = ["git", "reset", "-q", "--hard", tip];
    run("start again at the tip", command.map(String::from).to_vec())
}

fn run(name: &str, command: Vec<String>) -> Run {
    Run {
        name: name.to_owned(),
        command,
        time_limit: SignedDuration::from_mins(10),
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

fn inputs_of(cases: &[String]) -> Vec<String> {
    let cases = cases.iter().filter_map(|line| Case::read(line));
    cases.map(|case| written_input(&case.input)).collect()
}

fn told(findings: &Findings, kept: &Kept) -> String {
    match findings.check == DRAWN_COMPARISON && !kept.said.is_empty() {
        true => format!(
            "the check {DRAWN_COMPARISON} failed ({}). It asked the port inputs drawn after the session had ended:\n{}",
            findings.why,
            kept.said.trim_end()
        ),
        false => findings.to_string(),
    }
}

fn refused(previous: &PreviousRefusal, kept: &Kept) -> String {
    match &previous.refusal {
        Refusal::Failed(findings) => format!(
            "\n\nThe last try did not pass when it was landed: {}",
            told(findings, kept)
        ),
        other => format!("\n\nThe last try did not land: {}.", other.describe()),
    }
}
