use std::fmt::{Display, Formatter};
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use crate::exchange::{Exchanged, written_input};

const EXCHANGE: &str = include_str!("exchange.rs");
const DRIVER: &str = include_str!("../drivers/driver.rs");
const ASK_THE_ORIGINAL: &str = include_str!("../drivers/original.py");
const STDERR: &str = "stderr";
const STDERR_SHOWN_CHARACTERS: usize = 600;
const STARTS_WITHIN: Duration = Duration::from_secs(60);
const RUSTC_FOUND_ERRORS: i32 = 1;
const SIGKILL: i32 = 9;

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

pub struct Bench {
    pub python: PathBuf,
    pub rustc: PathBuf,
    pub scratch_in: PathBuf,
    pub answers_within: Duration,
}

impl Default for Bench {
    fn default() -> Bench {
        Bench {
            python: PathBuf::from("python3"),
            rustc: PathBuf::from("rustc"),
            scratch_in: std::env::temp_dir(),
            answers_within: Duration::from_secs(10),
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
        self.run(original, port, inputs)
            .unwrap_or_else(|why| Verdict::CouldNotRun { why })
    }

    fn run(
        &self,
        original: &Original<'_>,
        port: &Path,
        inputs: &[Vec<Exchanged>],
    ) -> Result<Verdict, String> {
        let arguments = arguments_of_each(inputs)?;
        let scratch = self.scratch()?;
        let heard = self.ask_the_original(scratch.path(), original, inputs)?;
        let port = match std::fs::read(port) {
            Ok(code) => code,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return heard.every_input_answered().map(|()| Verdict::NoPort);
            }
            Err(error) => return Err(format!("{}: {error}", port.display())),
        };
        let dir = folder_in(scratch.path(), "port")?;
        if let Some(output) = self.build(&dir, original.function, arguments, &port)? {
            return heard
                .every_input_answered()
                .map(|()| Verdict::DoesNotBuild { output });
        }
        let mut asked_port = Side::start(Command::new(dir.join(PROGRAM)), &dir)
            .map_err(|why| format!("the built port did not start: {why}"))?;
        asked_port.answers_within(self.answers_within)?;

        let mut differences = Vec::new();
        let mut asked = 0;
        for Answered { input, answer } in &heard.answers {
            let input_number = asked + 1;
            let (port, port_is_gone) = match asked_port.ask(input) {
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
                    input: input.clone(),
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
    ) -> Result<Heard, String> {
        let mut side = self.load_the_original(scratch, original)?;
        side.answers_within(self.answers_within)?;
        let mut heard = Heard {
            answers: Vec::new(),
            silence: None,
        };
        for input in inputs {
            let input = written_input(input);
            match side.ask(&input) {
                Ok(answer) => heard.answers.push(Answered { input, answer }),
                Err(silence) => {
                    let input_number = heard.answers.len() + 1;
                    heard.silence = Some(format!(
                        "the original {silence}, on input {input_number}: {input}"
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

    fn scratch(&self) -> Result<tempfile::TempDir, String> {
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

    fn load_the_original(&self, scratch: &Path, original: &Original<'_>) -> Result<Side, String> {
        let library = original
            .library
            .canonicalize()
            .map_err(|error| format!("{}: {error}", original.library.display()))?;
        let dir = folder_in(scratch, "original")?;
        write(&dir.join("ask.py"), ASK_THE_ORIGINAL.as_bytes())?;
        let mut python = Command::new(&self.python);
        python
            .args(["-I", "-B", "ask.py"])
            .arg(library)
            .args([original.module, original.function]);
        Side::start(python, &dir).map_err(|why| {
            format!(
                "the original {}:{} was not loaded: {why}",
                original.module, original.function
            )
        })
    }

    fn build(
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
        let built = self.compile(dir, PROGRAM, &program)?;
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
        let empty = self.compile(dir, "empty", "fn main() {}\n")?;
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

    fn compile(&self, dir: &Path, name: &str, code: &str) -> Result<Output, String> {
        let source = format!("{name}.rs");
        write(&dir.join(&source), code.as_bytes())?;
        Command::new(&self.rustc)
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

const PROGRAM: &str = "asks";

struct Answered {
    input: String,
    answer: String,
}

struct Heard {
    answers: Vec<Answered>,
    silence: Option<String>,
}

impl Heard {
    fn every_input_answered(&self) -> Result<(), String> {
        self.silence.clone().map_or(Ok(()), Err)
    }
}

fn arguments_of_each(inputs: &[Vec<Exchanged>]) -> Result<usize, String> {
    let first = inputs.first().ok_or("there are no inputs to compare on")?;
    match inputs.iter().position(|input| input.len() != first.len()) {
        None => Ok(first.len()),
        Some(at) => Err(format!(
            "input {} has {} arguments and input 1 has {}: a port takes the same number every time",
            at + 1,
            inputs[at].len(),
            first.len()
        )),
    }
}

fn folder_in(scratch: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = scratch.join(name);
    std::fs::create_dir(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    Ok(dir)
}

fn write(path: &Path, contents: &[u8]) -> Result<(), String> {
    std::fs::write(path, contents).map_err(|error| format!("{}: {error}", path.display()))
}

fn stderr_of(ran: &Output) -> String {
    String::from_utf8_lossy(&ran.stderr).trim().to_owned()
}

#[derive(Debug)]
enum Silence {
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
                    "gave no answer within {} seconds and was stopped",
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

struct Side {
    child: Child,
    channel: BufReader<UnixStream>,
    limit: Duration,
    stderr: PathBuf,
}

impl Side {
    fn start(mut command: Command, dir: &Path) -> Result<Side, String> {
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

    fn answers_within(&mut self, limit: Duration) -> Result<(), String> {
        self.limit = limit;
        let channel = self.channel.get_ref();
        channel
            .set_read_timeout(Some(limit))
            .and_then(|()| channel.set_write_timeout(Some(limit)))
            .map_err(|error| format!("a time limit of {limit:?}: {error}"))
    }

    fn ask(&mut self, input: &str) -> Result<String, Silence> {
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
