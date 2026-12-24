use std::collections::BTreeSet;
use std::fmt::{Display, Formatter};
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::ops::Range;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use crate::exchange::{Exchanged, written_input};
use crate::settings::Inputs;

const EXCHANGE: &str = include_str!("exchange.rs");
const DRIVER: &str = include_str!("../drivers/driver.rs");
const ASK_THE_ORIGINAL: &str = include_str!("../drivers/original.py");
const CLOCK: &str = include_str!("../drivers/clock.rs");
const LATER: Duration = Duration::from_secs(500 * 24 * 60 * 60 + 5 * 60 * 60 + 7 * 60 + 11);
const RAISES: &str = "raises ";
const SAYS_ITS_ANSWERS: &str = "answers";
const SAYS_THE_RAISES_IT_REACHED: &str = "raises";
pub(crate) const GAVE_NO_ANSWER: &str = "gave no answer";
const STDERR: &str = "stderr";
const STDERR_SHOWN_CHARACTERS: usize = 600;
const STARTS_WITHIN: Duration = Duration::from_secs(60);
const RUNS_ALWAYS_ASKED: Range<u32> = 0..2;
const RUNS_BEFORE_IT_IS_CALLED_CHANGED: Range<u32> = 2..5;
const RUSTC_FOUND_ERRORS: i32 = 1;
const SIGKILL: i32 = 9;
const WHAT_STD_STARTS_A_PROGRAM_WITH: [&[u8]; 2] = [b"\0execvp\0", b"\0posix_spawnp\0"];

#[derive(Debug, Clone, Copy)]
pub struct Original<'a> {
    pub library: &'a Path,
    pub module: &'a str,
    pub function: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub input_number: usize,
    pub input: String,
    pub original: String,
    pub port: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Case {
    pub input: Vec<Exchanged>,
    pub answer: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RaisedAt {
    pub file: String,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AskedTwice {
    pub cases: Vec<Case>,
    pub unstable: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reanswered {
    pub input_number: usize,
    pub input: String,
    pub recorded: String,
    pub now: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskedAgain {
    AsRecorded,
    Changed(Vec<Reanswered>),
    Unstable(Vec<Reanswered>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Same,
    Different {
        first: Difference,
        later: Vec<Difference>,
        asked: usize,
    },
    NoPort,
    DoesNotBuild {
        output: String,
    },
    CouldNotRun {
        why: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Linked {
    StartsNoProgram,
    CanStartAProgram,
    NoPort,
    NotWithoutUnsafe { output: String },
}

pub struct Bench {
    pub python: PathBuf,
    pub rustc: PathBuf,
    pub scratch_in: PathBuf,
    pub answers_within: Duration,
    pub inputs_drawn: usize,
    pub package: Option<PathBuf>,
    pub inputs: Inputs,
}

impl Default for Bench {
    fn default() -> Bench {
        Bench {
            python: PathBuf::from("python3"),
            rustc: PathBuf::from("rustc"),
            scratch_in: std::env::temp_dir(),
            answers_within: Duration::from_secs(10),
            inputs_drawn: 300,
            package: None,
            inputs: Inputs::new(),
        }
    }
}

impl RaisedAt {
    fn read(written: &str) -> Option<RaisedAt> {
        let (line, rest) = written.split_once(':')?;
        let (column, file) = rest.split_once(':')?;
        Some(RaisedAt {
            file: String::from(file),
            line: line.parse().ok()?,
            column: column.parse().ok()?,
        })
    }

    fn read_all(said: &str) -> Option<Vec<RaisedAt>> {
        match Exchanged::read(said)? {
            Exchanged::Text(raised) => raised.lines().map(RaisedAt::read).collect(),
            _ => None,
        }
    }
}

impl Bench {
    pub fn judge(
        &self,
        original: &Original<'_>,
        port: &Path,
        inputs: &[Vec<Exchanged>],
    ) -> Verdict {
        let judged = || {
            arguments_of_each(inputs.iter().map(Vec::as_slice))?;
            let scratch = self.scratch()?;
            let heard = self.ask_the_original(scratch.path(), original, inputs, 0)?;
            self.ask_the_port(scratch.path(), original.function, port, &heard)
        };
        judged().unwrap_or_else(|why| Verdict::CouldNotRun { why })
    }

    pub fn judge_as_recorded(&self, function: &str, port: &Path, cases: Vec<Case>) -> Verdict {
        let judged = || {
            let heard = Heard {
                answers: cases,
                silence: None,
            };
            self.ask_the_port(self.scratch()?.path(), function, port, &heard)
        };
        judged().unwrap_or_else(|why| Verdict::CouldNotRun { why })
    }

    pub fn link_without_unsafe(&self, function: &str, port: &Path) -> Result<Linked, String> {
        let Some(port) = code_of(port)? else {
            return Ok(Linked::NoPort);
        };
        let scratch = self.scratch()?;
        let dir = scratch.path();
        let program = format!(
            "#![forbid(unsafe_code)]\nmod port;\n\nfn main() {{\n    std::hint::black_box(port::r#{function} as *const ());\n}}\n"
        );
        write(&dir.join("port.rs"), &port)?;
        if let Some(output) = self.build_program(dir, &program)? {
            return Ok(Linked::NotWithoutUnsafe { output });
        }
        let linked = dir.join(PROGRAM);
        let linked =
            std::fs::read(&linked).map_err(|error| format!("{}: {error}", linked.display()))?;
        let names = |symbol: &&[u8]| linked.windows(symbol.len()).any(|bytes| bytes == *symbol);
        Ok(match WHAT_STD_STARTS_A_PROGRAM_WITH.iter().any(names) {
            true => Linked::CanStartAProgram,
            false => Linked::StartsNoProgram,
        })
    }

    pub fn ask_twice(
        &self,
        original: &Original<'_>,
        inputs: &[Vec<Exchanged>],
    ) -> Result<AskedTwice, String> {
        let scratch = self.scratch()?;
        let ask = |run| self.every_answer(scratch.path(), original, inputs, run);
        let (first, second) = (ask(0)?, ask(1)?);
        let asked = first.len();
        let mut cases: Vec<Case> = first
            .into_iter()
            .zip(second)
            .filter(|(first, second)| first.answer == second.answer)
            .map(|(first, _)| first)
            .collect();
        let unstable = asked - cases.len();
        if unstable > 0 && cases.iter().all(|case| case.answer.starts_with(RAISES)) {
            cases.clear();
        }
        Ok(AskedTwice { cases, unstable })
    }

    pub fn ask_again(&self, original: &Original<'_>, cases: &[Case]) -> Result<AskedAgain, String> {
        let scratch = self.scratch()?;
        let hear = |asked: Vec<(Reanswered, Vec<Exchanged>)>, runs: Range<u32>| {
            let (mut heard, inputs): (Vec<_>, Vec<_>) = asked.into_iter().unzip();
            for run in runs {
                let answers = self.every_answer(scratch.path(), original, &inputs, run)?;
                for (again, Case { answer, .. }) in heard.iter_mut().zip(answers) {
                    if !again.now.contains(&answer) {
                        again.now.push(answer);
                    }
                }
            }
            Ok::<_, String>(heard.into_iter().zip(inputs))
        };
        let recorded = cases
            .iter()
            .enumerate()
            .map(|(at, Case { input, answer })| {
                let again = Reanswered {
                    input_number: at + 1,
                    input: written_input(input),
                    recorded: answer.clone(),
                    now: Vec::new(),
                };
                (again, input.clone())
            })
            .collect();
        let varies = |again: &Reanswered| again.now.len() > 1;
        let mut otherwise: Vec<_> = hear(recorded, RUNS_ALWAYS_ASKED)?
            .filter(|(again, _)| varies(again) || !again.now.contains(&again.recorded))
            .collect();
        if otherwise.is_empty() {
            return Ok(AskedAgain::AsRecorded);
        }
        if !otherwise.iter().any(|(again, _)| varies(again)) {
            otherwise = hear(otherwise, RUNS_BEFORE_IT_IS_CALLED_CHANGED)?.collect();
        }
        let (unstable, changed): (Vec<_>, Vec<_>) = otherwise
            .into_iter()
            .map(|(again, _)| again)
            .partition(varies);
        Ok(match unstable.is_empty() {
            true => AskedAgain::Changed(changed),
            false => AskedAgain::Unstable(unstable),
        })
    }

    pub fn raises_reached(
        &self,
        original: &Original<'_>,
        cases: &[Case],
    ) -> Result<BTreeSet<RaisedAt>, String> {
        let scratch = self.scratch()?;
        let mut side =
            self.start_the_original(scratch.path(), original, 0, SAYS_THE_RAISES_IT_REACHED)?;
        side.answers_within(self.answers_within)?;
        let mut reached = BTreeSet::new();
        for Case { input, .. } in cases {
            let input = written_input(input);
            let said = side
                .ask(&input)
                .map_err(|silence| format!("the original {silence}, on the input {input}"))?;
            let raised = RaisedAt::read_all(&said)
                .ok_or_else(|| format!("{said:?} does not say which raises {input} reached"))?;
            reached.extend(raised);
        }
        Ok(reached)
    }

    fn every_answer(
        &self,
        scratch: &Path,
        original: &Original<'_>,
        inputs: &[Vec<Exchanged>],
        run: u32,
    ) -> Result<Vec<Case>, String> {
        let heard = self.ask_the_original(scratch, original, inputs, run)?;
        heard.every_input_answered().map(|()| heard.answers)
    }

    fn ask_the_port(
        &self,
        scratch: &Path,
        function: &str,
        port: &Path,
        heard: &Heard,
    ) -> Result<Verdict, String> {
        let arguments = arguments_of_each(heard.answers.iter().map(|case| case.input.as_slice()))?;
        let Some(port) = code_of(port)? else {
            return heard.every_input_answered().map(|()| Verdict::NoPort);
        };
        let dir = folder_in(scratch, "port")?;
        if let Some(output) = self.build(&dir, function, arguments, &port)? {
            return heard
                .every_input_answered()
                .map(|()| Verdict::DoesNotBuild { output });
        }
        let mut asked_port = Side::start(Command::new(dir.join(PROGRAM)), &dir)
            .map_err(|why| format!("the built port did not start: {why}"))?;
        asked_port.answers_within(self.answers_within)?;

        let mut differences = Vec::new();
        let mut asked = 0;
        for Case { input, answer } in &heard.answers {
            let input_number = asked + 1;
            let input = written_input(input);
            let (port, port_is_gone) = match asked_port.ask(&input) {
                Ok(answer) => (answer, false),
                Err(Silence::Killed) if !differences.is_empty() => break,
                Err(killed @ Silence::Killed) => {
                    return Err(format!(
                        "the port {killed}, on input {input_number}: {input}"
                    ));
                }
                Err(silence) => (silence.to_string(), true),
            };
            asked = input_number;
            if *answer != port {
                differences.push(Difference {
                    input_number,
                    input,
                    original: answer.clone(),
                    port,
                });
            }
            if port_is_gone {
                break;
            }
        }
        let mut differences = differences.into_iter();
        match differences.next() {
            None => heard.every_input_answered().map(|()| Verdict::Same),
            Some(first) => Ok(Verdict::Different {
                first,
                later: differences.collect(),
                asked,
            }),
        }
    }

    fn ask_the_original(
        &self,
        scratch: &Path,
        original: &Original<'_>,
        inputs: &[Vec<Exchanged>],
        run: u32,
    ) -> Result<Heard, String> {
        let mut side = self.load_the_original(scratch, original, run)?;
        side.answers_within(self.answers_within)?;
        let mut heard = Heard {
            answers: Vec::new(),
            silence: None,
        };
        for input in inputs {
            let written = written_input(input);
            match side.ask(&written) {
                Ok(answer) => heard.answers.push(Case {
                    input: input.clone(),
                    answer,
                }),
                Err(silence) => {
                    let input_number = heard.answers.len() + 1;
                    heard.silence = Some(format!(
                        "the original {silence}, on input {input_number}: {written}"
                    ));
                    break;
                }
            }
        }
        if heard.answers.is_empty() {
            heard.every_input_answered()?;
        }
        Ok(heard)
    }

    pub(crate) fn scratch(&self) -> Result<tempfile::TempDir, String> {
        let within = self
            .scratch_in
            .canonicalize()
            .map_err(|error| format!("{}: {error}", self.scratch_in.display()))?;
        if let Some(tree) = within
            .ancestors()
            .find(|parent| parent.join(".git").exists())
        {
            return Err(format!(
                "{} is inside the work tree {}, where a worker could change what is compared: point TMPDIR outside it",
                within.display(),
                tree.display()
            ));
        }
        tempfile::tempdir_in(&within).map_err(|error| format!("{}: {error}", within.display()))
    }

    pub(crate) fn load_the_original(
        &self,
        scratch: &Path,
        original: &Original<'_>,
        run: u32,
    ) -> Result<Side, String> {
        self.start_the_original(scratch, original, run, SAYS_ITS_ANSWERS)
    }

    fn start_the_original(
        &self,
        scratch: &Path,
        original: &Original<'_>,
        run: u32,
        says: &str,
    ) -> Result<Side, String> {
        let library = original
            .library
            .canonicalize()
            .map_err(|error| format!("{}: {error}", original.library.display()))?;
        let dir = folder_in(scratch, &format!("original-{run}"))?;
        let ahead = LATER * run;
        write(&dir.join("ask.py"), ASK_THE_ORIGINAL.as_bytes())?;
        let mut python = Command::new(&self.python);
        python
            .args(["-P", "-s", "-B", "ask.py"])
            .arg(library)
            .args([original.module, original.function])
            .arg(ahead.as_secs().to_string())
            .arg(says);
        for (name, _) in std::env::vars_os() {
            if name.as_encoded_bytes().starts_with(b"PYTHON") {
                python.env_remove(name);
            }
        }
        python.env("PYTHONHASHSEED", (run + 1).to_string());
        if !ahead.is_zero() {
            python.env("LD_PRELOAD", self.build_clock(&dir, ahead)?);
        }
        Side::start(python, &dir).map_err(|why| {
            format!(
                "the original {}:{} was not loaded: {why}",
                original.module, original.function
            )
        })
    }

    fn build_clock(&self, original: &Path, ahead: Duration) -> Result<PathBuf, String> {
        let dir = folder_in(original, "clock")?;
        let code = format!("{CLOCK}\nconst SECONDS_AHEAD: i64 = {};\n", ahead.as_secs());
        let built = self.compile(&dir, "clock", &code, &["--crate-type", "cdylib"])?;
        if built.status.success() {
            return Ok(dir.join("clock"));
        }
        Err(format!(
            "{} did not build the clock of a later run ({}): {}",
            self.rustc.display(),
            built.status,
            stderr_of(&built)
        ))
    }

    pub(crate) fn build(
        &self,
        dir: &Path,
        function: &str,
        arguments: usize,
        port: &[u8],
    ) -> Result<Option<String>, String> {
        let taken: Vec<String> = (0..arguments)
            .map(|at| format!("driver::taken(&given[{at}])?"))
            .collect();
        let program = format!(
            "mod driver;\nmod exchange;\nmod port;\n\nfn main() {{\n    driver::answer_each_input(|given| {{\n        Ok(driver::Answer::said(&port::r#{function}({})))\n    }});\n}}\n",
            taken.join(", ")
        );
        write(&dir.join("driver.rs"), DRIVER.as_bytes())?;
        write(&dir.join("exchange.rs"), EXCHANGE.as_bytes())?;
        write(&dir.join("port.rs"), port)?;
        self.build_program(dir, &program)
    }

    fn build_program(&self, dir: &Path, program: &str) -> Result<Option<String>, String> {
        let built = self.compile(dir, PROGRAM, program, &[])?;
        if built.status.success() {
            return Ok(None);
        }
        if built.status.code() != Some(RUSTC_FOUND_ERRORS) {
            return Err(format!(
                "{} did not finish building the port ({}): {}",
                self.rustc.display(),
                built.status,
                stderr_of(&built)
            ));
        }
        let empty = self.compile(dir, "empty", "fn main() {}\n", &[])?;
        if !empty.status.success() {
            return Err(format!(
                "{} does not build an empty program ({}): {}",
                self.rustc.display(),
                empty.status,
                stderr_of(&empty)
            ));
        }
        Ok(Some(stderr_of(&built)))
    }

    fn compile(
        &self,
        dir: &Path,
        name: &str,
        code: &str,
        options: &[&str],
    ) -> Result<Output, String> {
        let source = format!("{name}.rs");
        write(&dir.join(&source), code.as_bytes())?;
        Command::new(&self.rustc)
            .args(options)
            .args([
                "--edition",
                "2024",
                "-A",
                "warnings",
                "-o",
                name,
                source.as_str(),
            ])
            .current_dir(dir)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("{}: {error}", self.rustc.display()))
    }
}

pub(crate) const PROGRAM: &str = "asks";

struct Heard {
    answers: Vec<Case>,
    silence: Option<String>,
}

impl Heard {
    fn every_input_answered(&self) -> Result<(), String> {
        self.silence.clone().map_or(Ok(()), Err)
    }
}

fn arguments_of_each<'a>(inputs: impl Iterator<Item = &'a [Exchanged]>) -> Result<usize, String> {
    let mut counts = inputs.map(<[Exchanged]>::len).enumerate();
    let (_, first) = counts.next().ok_or("there are no inputs to compare on")?;
    match counts.find(|(_, count)| *count != first) {
        None => Ok(first),
        Some((at, count)) => Err(format!(
            "input {} has {count} arguments and input 1 has {first}: a port takes the same number every time",
            at + 1
        )),
    }
}

fn code_of(port: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(port) {
        Ok(code) => Ok(Some(code)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", port.display())),
    }
}

pub(crate) fn folder_in(scratch: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = scratch.join(name);
    std::fs::create_dir(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    Ok(dir)
}

pub(crate) fn write(path: &Path, contents: &[u8]) -> Result<(), String> {
    std::fs::write(path, contents).map_err(|error| format!("{}: {error}", path.display()))
}

pub(crate) fn stderr_of(ran: &Output) -> String {
    String::from_utf8_lossy(&ran.stderr).trim().to_owned()
}

#[derive(Debug)]
pub(crate) enum Silence {
    StoppedAfter(Duration),
    Killed,
    Ended { how: String },
}

impl Display for Silence {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Silence::StoppedAfter(limit) => {
                write!(
                    f,
                    "{GAVE_NO_ANSWER} within {} seconds and was stopped",
                    limit.as_secs_f64()
                )
            }
            Silence::Killed => write!(
                f,
                "was killed from outside, as the kernel does when memory runs out"
            ),
            Silence::Ended { how } => write!(f, "ended without an answer ({how})"),
        }
    }
}

pub(crate) struct Side {
    child: Child,
    channel: BufReader<UnixStream>,
    limit: Duration,
    stderr: PathBuf,
}

impl Side {
    pub(crate) fn start(mut command: Command, dir: &Path) -> Result<Side, String> {
        let stderr = dir.join(STDERR);
        let program = Path::new(command.get_program()).to_path_buf();
        let failed = |error: std::io::Error| format!("{}: {error}", program.display());
        let (ours, theirs) = UnixStream::pair().map_err(failed)?;
        let child = command
            .current_dir(dir)
            .stdin(OwnedFd::from(theirs))
            .stdout(Stdio::null())
            .stderr(File::create(&stderr).map_err(failed)?)
            .spawn()
            .map_err(failed)?;
        drop(command);
        let mut side = Side {
            child,
            channel: BufReader::new(ours),
            limit: STARTS_WITHIN,
            stderr,
        };
        side.answers_within(STARTS_WITHIN)?;
        match side.hear() {
            Ok(ready) if ready == "ready" => Ok(side),
            Ok(other) => Err(format!("it said {other:?} before it was ready")),
            Err(silence) => Err(format!("it {silence}")),
        }
    }

    pub(crate) fn answers_within(&mut self, limit: Duration) -> Result<(), String> {
        self.limit = limit;
        let channel = self.channel.get_ref();
        channel
            .set_read_timeout(Some(limit))
            .and_then(|()| channel.set_write_timeout(Some(limit)))
            .map_err(|error| format!("a time limit of {limit:?}: {error}"))
    }

    pub(crate) fn ask(&mut self, input: &str) -> Result<String, Silence> {
        let sent = self
            .channel
            .get_mut()
            .write_all(format!("{input}\n").as_bytes());
        if let Err(error) = sent {
            return Err(self.silence(&error));
        }
        let answer = self.hear()?;
        Ok(match Exchanged::read(&answer) {
            Some(value) => value.written(),
            None => answer,
        })
    }

    fn hear(&mut self) -> Result<String, Silence> {
        let mut line = String::new();
        match self.channel.read_line(&mut line) {
            Ok(_) => match line.strip_suffix('\n') {
                Some(answer) => Ok(String::from(answer)),
                None => Err(self.ended()),
            },
            Err(error) => Err(self.silence(&error)),
        }
    }

    fn silence(&mut self, error: &std::io::Error) -> Silence {
        match error.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => Silence::StoppedAfter(self.limit),
            _ => self.ended(),
        }
    }

    fn ended(&mut self) -> Silence {
        let _ = self.child.kill();
        match self.child.wait() {
            Ok(status) if status.signal() == Some(SIGKILL) => Silence::Killed,
            Ok(status) => Silence::Ended {
                how: format!("{status}{}", self.last_words()),
            },
            Err(error) => Silence::Ended {
                how: error.to_string(),
            },
        }
    }

    fn last_words(&self) -> String {
        let written = std::fs::read(&self.stderr).unwrap_or_default();
        let written = String::from_utf8_lossy(&written);
        let lines: Vec<&str> = written
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let words = lines.join(" | ");
        let hidden = words
            .chars()
            .count()
            .saturating_sub(STDERR_SHOWN_CHARACTERS);
        match words.is_empty() {
            true => String::new(),
            false => format!(": {}", words.chars().skip(hidden).collect::<String>()),
        }
    }
}

impl Drop for Side {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
