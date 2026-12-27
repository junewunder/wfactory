use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use wf::anyhow::{self, Context};
use wf::{
    Answer, Ask, Check, Cx, Findings, Gathered, MustRunTests, Outcome, PreviousRefusal, Ran,
    Rebase, Refusal, Run, RunCheck, Said, SignedDuration, Stop, Unit, Verdict, Workspace,
};

use crate::answered::{WAIVE, opening, ruling_of};
use crate::committed::Committed;
use crate::compare::{
    FOUND, IF_WRITTEN, LIBRARY_AT, RECORDING_AT, SEED, module_and_function, seed_shown_in,
    usable_recording,
};
use crate::keep_found::{INPUT, KEEP_FOUND, PORT_AT};
use crate::record::{RECORDED, file_name};
use crate::rulings_said::{
    RULINGS, needs_confirmation, told as rulings_told, told_of, usable_rulings,
};
use crate::since_ported::SincePorted;
use crate::starts_no_program::STARTS_NO_PROGRAM_COMMAND;
use crate::{
    Case, Library, Recording, Ruling, Rulings, SETTINGS, Settings, Wants, short_source,
    written_input,
};

pub const KIND: &str = "port";
pub const CHECK_LEFT_OUT_ENV: &str = "PY_TO_RS_FACTORY_CHECK_LEFT_OUT";
pub const CHECKS: [&str; 10] = [
    RECORDING_IS_WHOLE,
    ORIGINAL_AS_RECORDED,
    MAY_CHANGE,
    RULINGS_HELD,
    WRITTEN,
    COMPARISON,
    STARTS_NO_PROGRAM,
    FOUND_HELD,
    FOUND_COMPARISON,
    DRAWN_COMPARISON,
];
pub const PAYLOAD_EXAMPLE: &str = r#"{"function":"package.module:function"}"#;

const MAY_CHANGE: &str = "may change";
const RECORDING_IS_WHOLE: &str = "recording is whole";
const COMPARISON: &str = "comparison";
const ORIGINAL_AS_RECORDED: &str = "original as recorded";
const WRITTEN: &str = "port written";
const STARTS_NO_PROGRAM: &str = "starts no program";
const FOUND_HELD: &str = "found cases held";
const FOUND_COMPARISON: &str = "found cases";
const DRAWN_COMPARISON: &str = "drawn comparison";
const CHECKED_COMMIT: &str = "HEAD";
const DRAWN_SEED: &str = "the seed drawn for this candidate";
const FOUND_BEFORE: &str = "the cases found before";
const KEPT: &str = "the cases kept";
const GATHERED_SOURCE: &str = "original.md";
const GATHERED_RECORDING: &str = "recording.txt";
const RULINGS_HELD: &str = "rulings held";
const SOURCE_ASKED_ABOUT: &str = "the source the owner is asked about";
const WAIVER_LANDED: &str = "the waiver that landed";
const RULED: &str = "what the owner ruled";
const LANDED_PORT: &str = "the port that landed";
const ANSWERED_BEFORE: &str = "whether the owner had answered before this attempt";
const SINCE_PORTED: &str = "what changed since the port landed";
const GATHERED_RULINGS: &str = "rulings.txt";
const GATHERED_ANSWERS: &str = "rulings_since.txt";
const GATHERED_LAST_TRY: &str = "last_try.rs";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Payload {
    pub function: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_if_the_landed_port_fails: bool,
}

#[derive(Clone)]
struct Wanted {
    settings: Settings,
    module: String,
    function: String,
    left_out: Option<&'static str>,
    libraries: Libraries,
}

#[derive(Clone, Default)]
struct Libraries {
    read: Arc<Mutex<BTreeMap<String, Arc<Library>>>>,
}

impl Libraries {
    fn at(&self, settings: &Settings, landed: &Committed<'_>) -> anyhow::Result<Arc<Library>> {
        let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(library) = read.get(landed.commit) {
            return Ok(Arc::clone(library));
        }
        let scratch = tempfile::tempdir()?;
        let folder = settings.unpack(landed, scratch.path())?;
        let library = settings
            .bench()
            .describe_what_parses(&folder)
            .map_err(anyhow::Error::msg)?;
        let library = Arc::new(library);
        read.insert(landed.commit.to_owned(), Arc::clone(&library));
        Ok(library)
    }
}

#[derive(Serialize, Deserialize)]
struct Kept {
    cases: Option<Vec<String>>,
    said: String,
}

#[derive(Serialize, Deserialize)]
struct Waiver {
    question: i64,
    words: String,
    needs_confirmation: bool,
}

#[derive(Serialize, Deserialize)]
struct Ruled {
    rulings: Rulings,
    file: Option<String>,
    adds_to_the_landed: bool,
    heard: String,
}

struct Refused<'a> {
    seed: u64,
    port_at: &'a str,
}

impl Wanted {
    fn is_checked(&self, check: &str) -> bool {
        self.left_out != Some(check)
    }

    fn original(&self) -> String {
        format!("{}:{}", self.module, self.function)
    }

    fn port(&self) -> String {
        self.settings.port_path(&self.original())
    }

    fn recording(&self) -> String {
        recording_path(&self.original())
    }

    fn found(&self) -> String {
        found_path(&self.original())
    }

    fn rulings(&self) -> String {
        rulings_path(&self.original())
    }

    fn library_at(&self, landed: &Committed<'_>) -> anyhow::Result<Arc<Library>> {
        self.libraries.at(&self.settings, landed)
    }

    fn landed_rulings(&self, landed: &Committed<'_>) -> anyhow::Result<(Option<String>, Rulings)> {
        let path = self.rulings();
        let file = landed.read_if_there(&path)?;
        let rulings = usable_rulings(file.clone(), &path, &self.original())?;
        Ok((file, rulings))
    }

    fn landed_waiver(&self, landed: &Committed<'_>) -> anyhow::Result<Option<Waiver>> {
        let (_, rulings) = self.landed_rulings(landed)?;
        let Some(waiver) = rulings.waiver() else {
            return Ok(None);
        };
        Ok(Some(Waiver {
            question: waiver.question,
            words: waiver.words.clone(),
            needs_confirmation: waiver
                .needs_confirmation(&self.original(), self.library_at(landed)?.as_ref()),
        }))
    }

    fn source_asked_about(&self, landed: &Committed<'_>) -> anyhow::Result<String> {
        let library = self.library_at(landed)?;
        let function = library
            .function(&self.module, &self.function)
            .map_err(anyhow::Error::msg)?;
        Ok(short_source(&function.source))
    }

    fn ruled(&self, landed: &Committed<'_>, answers: &[Answer]) -> anyhow::Result<Ruled> {
        let (_, recording) = self.read_recording(landed)?;
        let arguments = recording.cases.first().map_or(0, |case| case.input.len());
        let (landed_file, landed_rulings) = self.landed_rulings(landed)?;
        let mut rulings = landed_rulings.clone();
        let mut heard = String::new();
        for answer in answers {
            match ruling_of(answer, &self.original(), arguments) {
                Ok(ruling) => {
                    heard.push_str(&self.heard(&ruling));
                    rulings.add(ruling);
                }
                Err(why) => heard.push_str(&format!(
                    "q:{}: no ruling was written, because {why}. The checks want what they wanted before\n",
                    answer.question.0
                )),
            }
        }
        let adds_to_the_landed = rulings != landed_rulings;
        let file = match adds_to_the_landed {
            true => Some(rulings.written().map_err(anyhow::Error::msg)?),
            false => landed_file,
        };
        Ok(Ruled {
            rulings,
            file,
            adds_to_the_landed,
            heard,
        })
    }

    fn heard(&self, ruling: &Ruling) -> String {
        let so = match ruling.wants {
            Wants::Waived => format!(
                "Leave {} as it is on the branch, without what you wrote in it, and submit done",
                self.port()
            ),
            Wants::Answers(_) => String::from(
                "The checks want these answers for these inputs, and the original's for every other",
            ),
        };
        format!(
            "{}  It is written in {}, which lands with your work, so leave that file as it is. {so}\n",
            told_of(ruling),
            self.rulings()
        )
    }

    fn write_rulings(&self, workspace: &Workspace, answers: &[Answer]) -> anyhow::Result<Ruled> {
        let ruled = self.ruled(&Committed::landed(workspace), answers)?;
        let folder = workspace.path.join(RULINGS);
        let path = workspace.path.join(self.rulings());
        for link in [&folder, &path] {
            if link.is_symlink() {
                std::fs::remove_file(link).with_context(|| link.display().to_string())?;
            }
        }
        match &ruled.file {
            Some(written) => {
                std::fs::create_dir_all(&folder).with_context(|| folder.display().to_string())?;
                std::fs::write(&path, written).with_context(|| path.display().to_string())?;
            }
            None if path.try_exists()? => {
                std::fs::remove_file(&path).with_context(|| path.display().to_string())?;
            }
            None => {}
        }
        Ok(ruled)
    }

    fn known_rulings(&self, landed: &Committed<'_>, own: Rulings) -> anyhow::Result<String> {
        let (_, recording) = self.read_recording(landed)?;
        let mut known = vec![own];
        for path in landed.files_in(RULINGS)? {
            if path == self.rulings() {
                continue;
            }
            let written = landed.read(&path)?;
            let rulings = Rulings::read(&written)
                .map_err(anyhow::Error::msg)
                .with_context(|| format!("the rulings {path} cannot be used"))?;
            let module = rulings.function.split(':').next().unwrap_or_default();
            if file_of(module, &recording).is_some() {
                known.push(rulings);
            }
        }
        known.retain(|rulings| !rulings.rulings.is_empty());
        if known.is_empty() {
            return Ok(String::new());
        }
        let library = self.library_at(landed)?;
        let told: String = known
            .iter()
            .map(|rulings| rulings_told(rulings, &library))
            .collect();
        Ok(format!(
            "What the project ruled on {} and on the functions in the library files it imports.\nThe checks want the answers ruled on {} itself. For every other input they want the original's answer, also where the original calls a function with a ruling. If such a ruling should change what this function answers, ask the project.\n\n{told}",
            self.original(),
            self.original()
        ))
    }

    fn rulings_held(&self, branch: &str, handed_in: &str, file: Option<&str>) -> RunCheck {
        let held = [
            "sh",
            "-c",
            r#"if test "$(git rev-parse HEAD)" != "$1" && git merge-base --is-ancestor HEAD "$2"; then
    echo "not checked: this commit is on the branch already, so it is not the work"
    exit 0
fi
if test $# = 2; then
    ! test -e "$0" && ! test -h "$0" && exit 0
else
    test -f "$0" && ! test -h "$0" && printf '%s' "$3" | cmp -s - "$0" && exit 0
fi
echo "$0 differs from what the session received. Only the project can rule. Leave that file as you find it"
exit 1"#,
            &self.rulings(),
            handed_in,
            branch,
        ];
        let held = held.into_iter().chain(file).map(String::from);
        check(RULINGS_HELD, held.collect())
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
        let recording = match &written {
            Ok(written) if !self.is_checked(RECORDING_IS_WHOLE) => {
                Recording::read_though_not_whole(written).map_err(anyhow::Error::msg)
            }
            _ => usable_recording(
                written.as_deref().map_err(String::as_str),
                Path::new(&path),
                &self.original(),
                None,
            ),
        }
        .context("a port is proven by the recording committed on the branch it lands on")?;
        Ok((written.unwrap_or_default(), recording))
    }

    fn source(&self, landed: &Committed<'_>) -> anyhow::Result<String> {
        let (_, recording) = self.read_recording(landed)?;
        let own = file_of(&self.module, &recording).with_context(|| {
            format!(
                "{} names no Python file of the module {}",
                self.recording(),
                self.module
            )
        })?;
        let in_repo = |file: &str| {
            let path = self.settings.imported_from().join(file);
            path.display().to_string()
        };
        let own_path = in_repo(&own);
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
            .map(|path| format!("- {}\n", in_repo(path)))
            .collect();
        if !others.is_empty() {
            said.push_str(&format!(
                "\nThe files of the library it imports, directly or through another:\n\n{}",
                others.concat()
            ));
        }
        if let Some(inputs) = self.settings.inputs.get(&self.original()) {
            let given: String = inputs
                .iter()
                .map(|(name, given)| format!("- `{name}`: {given}\n"))
                .collect();
            said.push_str(&format!(
                "\nThe port is asked only what these types allow, which {SETTINGS} gives in place of the function's own:\n\n{given}"
            ));
        }
        Ok(said)
    }

    fn compare(&self, name: &str, asked: &[&str]) -> Result<RunCheck, Stop> {
        let mut command = vec![
            this_factory()?,
            String::from("compare"),
            self.original(),
            String::from("--port"),
            self.port(),
        ];
        command.extend(asked.iter().map(|word| String::from(*word)));
        command.extend([format!("--{RULINGS}"), self.rulings()]);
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
            self.compare_asking_the_original(COMPARISON, &["--recording", &self.recording()])?,
            check(
                STARTS_NO_PROGRAM,
                vec![
                    this_factory()?,
                    String::from(STARTS_NO_PROGRAM_COMMAND),
                    self.original(),
                    String::from("--port"),
                    self.port(),
                    format!("--{IF_WRITTEN}"),
                ],
            ),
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
        checks.retain(|check| self.is_checked(&check.name));
        Ok(checks)
    }

    fn gate(
        &self,
        ruled: &Ruled,
        kept: &Kept,
        rulings_held: RunCheck,
        may_run: Vec<RunCheck>,
        seed: u64,
    ) -> Result<Vec<Check>, Stop> {
        let is_waived = ruled.rulings.waiver().is_some();
        let mut may_change = Vec::new();
        if !is_waived {
            may_change.push(self.port());
        }
        if kept.cases.is_some() {
            may_change.push(self.found());
        }
        if ruled.adds_to_the_landed {
            may_change.push(self.rulings());
        }
        let mut gate = vec![Check::may_change(may_change)?, Check::Run(rulings_held)];
        if !is_waived {
            gate.extend(may_run.into_iter().map(Check::Run));
            gate.push(Check::Run(self.drawn_comparison(seed)?));
        }
        gate.retain(|check| self.is_checked(check.name()));
        Ok(gate)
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
                format!("--{RULINGS}"),
                self.rulings(),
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

    fn why_no_port_can_be_judged(
        &self,
        cx: &mut Cx<'_>,
        workspace: &Workspace,
    ) -> Result<Option<String>, Stop> {
        if !self.is_checked(ORIGINAL_AS_RECORDED) {
            return Ok(None);
        }
        let command = [
            &*this_factory()?,
            "compare",
            &self.original(),
            &format!("--{LIBRARY_AT}"),
            &workspace.base,
            "--recording",
            &self.recording(),
            &format!("--{RECORDING_AT}"),
            &workspace.base,
        ];
        let command = command.map(String::from).to_vec();
        let ran = cx.run(workspace, run(ORIGINAL_AS_RECORDED, command))?;
        if ran.succeeded() {
            return Ok(None);
        }
        Ok(Some(format!(
            "no port of {} can be judged now ({}):\n{}",
            self.original(),
            ran.how,
            ran.output_tail()?.trim_end()
        )))
    }

    fn landed_port_passes(&self, cx: &mut Cx<'_>, workspace: &Workspace) -> Result<bool, Stop> {
        if workspace.head != workspace.base {
            return Ok(false);
        }
        let found = cx.observe(workspace, LANDED_PORT, |workspace| {
            let landed = Committed::landed(workspace);
            let port = landed.read_if_there(&self.port()).map_err(shown)?;
            let found = self.found_in(&[landed]).map_err(shown)?;
            Ok::<_, String>(port.map(|_| found.unwrap_or_default()))
        })?;
        let Some(found) = found else {
            return Ok(false);
        };
        let found = (!found.is_empty()).then_some(found);
        let seed = cx.observe(workspace, DRAWN_SEED, |_| random_seed())?;
        let mut checks = self.checks(found.as_deref())?;
        checks.push(self.drawn_comparison(seed)?);
        checks.retain(|check| self.is_checked(&check.name) && check.name != FOUND_HELD);
        for check in checks {
            if !cx
                .run(workspace, run(&check.name, check.command))?
                .succeeded()
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn since_ported(&self, landed: &Committed<'_>) -> anyhow::Result<String> {
        let (_, recording) = self.read_recording(landed)?;
        let (_, rulings) = self.landed_rulings(landed)?;
        let since = SincePorted::at(landed, &self.port(), &recording, &rulings)?;
        Ok(since.map_or_else(String::new, |since| {
            format!(
                "\n\nThe port in {} was written before the library changed. Change it to answer as the original does now. {}",
                self.port(),
                since.told().trim_end()
            )
        }))
    }

    fn drawn_comparison(&self, seed: u64) -> Result<RunCheck, Stop> {
        self.compare_asking_the_original(
            DRAWN_COMPARISON,
            &[&format!("--{SEED}"), &seed.to_string()],
        )
    }

    fn prompt(&self, unit: &Unit, source: &str) -> String {
        let Wanted { function, .. } = self;
        let context = match unit.body.trim() {
            "" => String::new(),
            body => format!("\n\n{body}"),
        };
        format!(
            "Port the Python function `{}` to Rust in {}. Change no other file.{context}\n\nThe gathered {GATHERED_SOURCE} holds its source, and {GATHERED_RECORDING} holds what it answers: one line for each input, its arguments separated by tabs, then => and the answer. The recording is a sample. Port what the source does for every input, not only the recorded ones: once you have submitted, the port is also asked inputs drawn only then.\n\n- The file holds `pub fn {function}` with the arguments in the same order, and whatever else it needs. It uses the standard library only, in edition 2024.\n- An argument is &str or String for str, an integer type for int, f64 for float, bool for bool, and Option of one of these where it can be None. The answer uses the same types, and () for None.\n- A function that can raise answers Result<_, &'static str>. The Err is the exception's type, such as Err(\"ValueError\"). Its message is not compared.\n- The port starts no other program and holds no `unsafe` code. The check `{STARTS_NO_PROGRAM}` refuses both.\n\nThe check `{COMPARISON}` builds the port, asks it every recorded input and shows where its answer differs from the original's.\n\nCopy what the original answers, odd answers included, and correct none on your own. If an answer looks unintended, you may ask the project about it with `ask_owner`:\n\n- Begin `question` with `{}`, exactly so.\n- Give the input, the original's answer and the alternative in `detail`.\n- Give an option for each answer, the original's included. Its `changes` holds nothing but lines as {GATHERED_RECORDING} has them: the input, a tab, => and the answer to give. An option with the key `{WAIVE}` says instead that the function needs no port.\n\nWhat the project chooses is written in {} before the next session. The checks then want the ruled answer for the inputs it names and the original's for every other. Never write that file yourself.",
            self.original(),
            self.port(),
            opening(&self.original(), source),
            self.rulings(),
        )
    }
}

pub fn recording_path(original: &str) -> String {
    format!("{RECORDED}/{}", file_name(original))
}

pub fn found_path(original: &str) -> String {
    format!("{FOUND}/{}", file_name(original))
}

pub fn rulings_path(original: &str) -> String {
    format!("{RULINGS}/{}", file_name(original))
}

pub fn this_factory() -> Result<String, Stop> {
    wf::executable()
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| Stop::ObserveFailed {
            name: String::from("the factory's own path"),
            why: error.to_string(),
        })
}

fn file_of(module: &str, recording: &Recording) -> Option<String> {
    let module = module.replace('.', "/");
    [format!("{module}.py"), format!("{module}/__init__.py")]
        .into_iter()
        .find(|path| recording.files.contains_key(path))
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
        must_run_tests: MustRunTests::OnATarget,
    }
}

pub fn port(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    port_checked(cx, unit, None)
}

pub fn port_without(cx: &mut Cx<'_>, unit: &Unit, left_out: &'static str) -> Result<Outcome, Stop> {
    port_checked(cx, unit, Some(left_out))
}

fn port_checked(
    cx: &mut Cx<'_>,
    unit: &Unit,
    left_out: Option<&'static str>,
) -> Result<Outcome, Stop> {
    let Payload {
        function: named,
        only_if_the_landed_port_fails,
    } = unit.payload()?;
    let (module, function) = match module_and_function(&named) {
        Ok(named) => named,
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
    let settings = cx.observe(&workspace, SETTINGS, |workspace| {
        Settings::committed(&Committed::landed(workspace)).map_err(shown)
    })?;
    let rounds = settings.limits.rounds;
    let session_minutes = i64::from(settings.limits.session_minutes.get());
    let wanted = Wanted {
        settings,
        module,
        function,
        left_out,
        libraries: Libraries::default(),
    };
    let waiver = cx.observe(&workspace, WAIVER_LANDED, |workspace| {
        wanted
            .landed_waiver(&Committed::landed(workspace))
            .map_err(shown)
    })?;
    if let Some(waiver) = waiver {
        return Ok(already_waived(&wanted, &waiver));
    }
    let mut read_first = gathered(cx, &workspace, &wanted)?;
    if let Some(why) = wanted.why_no_port_can_be_judged(cx, &workspace)? {
        return Ok(Outcome::HandedBack { why });
    }
    let source = cx.observe(&workspace, SOURCE_ASKED_ABOUT, |workspace| {
        wanted
            .source_asked_about(&Committed::landed(workspace))
            .map_err(shown)
    })?;
    let answers = cx.answers()?;
    let answered_before = cx.observe(&workspace, ANSWERED_BEFORE, |_| {
        Ok::<_, String>(!answers.is_empty())
    })?;
    if only_if_the_landed_port_fails
        && !answered_before
        && wanted.landed_port_passes(cx, &workspace)?
    {
        return Ok(Outcome::finished(format!(
            "no session was needed: {} on the branch already gives the wanted answers, also to newly drawn inputs",
            wanted.port()
        )));
    }
    let since_ported = cx.observe(&workspace, SINCE_PORTED, |workspace| {
        wanted
            .since_ported(&Committed::landed(workspace))
            .map_err(shown)
    })?;
    let rulings = cx.gather(&workspace, GATHERED_RULINGS, |workspace| {
        let handed_over = || {
            let Ruled { rulings, heard, .. } = wanted.write_rulings(workspace, &answers)?;
            let known = wanted.known_rulings(&Committed::landed(workspace), rulings)?;
            Ok(match heard.is_empty() {
                true => known,
                false => {
                    format!("{known}\nWhat the project has answered for this unit:\n\n{heard}")
                }
            })
        };
        handed_over().map_err(shown)
    })?;
    if rulings.bytes() > 0 {
        read_first.push(rulings);
    }
    let later = wanted.clone();
    cx.gather_after_first_session(GATHERED_ANSWERS, move |cx, workspace| {
        let answers = cx.answers().map_err(|error| error.to_string())?;
        let ruled = later.write_rulings(workspace, &answers).map_err(shown)?;
        Ok(ruled.heard)
    });
    let mut prompt = wanted.prompt(unit, &source);
    prompt.push_str(&since_ported);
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
    for _ in 0..rounds.get() {
        let may_run = wanted.checks(kept.cases.as_deref())?;
        let ask = Ask {
            prompt: format!("{prompt}{}{feedback}", wanted.about_the_found(&kept)),
            time_limit: SignedDuration::from_mins(session_minutes),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: may_run.clone(),
            may_start: Vec::new(),
            may_prove: Vec::new(),
            read_first: read_first.clone(),
            worker: None,
            continues: None,
            silent_after: None,
            asks_once_for: Vec::new(),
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
        let answers = cx.answers()?;
        let ruled = cx.observe(&workspace, RULED, |workspace| {
            wanted
                .ruled(&Committed::landed(workspace), &answers)
                .map_err(shown)
        })?;
        let seed = cx.observe(&workspace, DRAWN_SEED, |_| random_seed())?;
        let branch = format!("refs/remotes/{}/{}", cx.repo().remote, cx.repo().branch);
        let rulings_held = wanted.rulings_held(&branch, candidate.commit(), ruled.file.as_deref());
        let gate = wanted.gate(&ruled, &kept, rulings_held, may_run, seed)?;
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
                if check == COMPARISON
                    && let Some(why) = wanted.why_no_port_can_be_judged(cx, &workspace)?
                {
                    return Ok(Outcome::HandedBack { why });
                }
                return Ok(Outcome::HandedBack {
                    why: format!("{check} gave no verdict: {why}"),
                });
            }
        }
    }
    Ok(Outcome::Needs {
        question: format!(
            "{rounds} rounds gave no port of {} that passes. Try again, or leave it unported?{feedback}",
            wanted.original()
        ),
    })
}

fn already_waived(wanted: &Wanted, waiver: &Waiver) -> Outcome {
    let Waiver {
        question,
        words,
        needs_confirmation: unconfirmed,
    } = waiver;
    let original = wanted.original();
    let waived = format!("the project waived {original} (q:{question}): {words:?}");
    match unconfirmed {
        false => Outcome::finished(format!("no port is needed: {waived}")),
        true => Outcome::Needs {
            question: format!(
                "Does {original} still need no port?\n\nEarlier, {waived}. {}. If it needs none, drop this unit. If it needs one, take the waiver out of {} on the branch and requeue this unit.",
                needs_confirmation(&original, *question),
                wanted.rulings()
            ),
        },
    }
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
        Refusal::Failed(findings) if findings.check == RULINGS_HELD => format!(
            "\n\nThe last try did not land: what the project ruled on this function changed on the branch while it waited. The checks now want what {GATHERED_RULINGS} says, and with no such file the original's answer for every input."
        ),
        Refusal::Failed(findings) => format!(
            "\n\nThe last try did not pass when it was landed: {}",
            told(findings, kept)
        ),
        other => format!("\n\nThe last try did not land: {}.", other.describe()),
    }
}
