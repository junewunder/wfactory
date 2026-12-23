use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::library::{Function, Input, PACKAGE, SOURCES, Value, write_library};

#[derive(Debug, Clone, PartialEq)]
pub struct Difference {
    pub input: Input,
    pub original: String,
    pub port: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Same,
    Different(Vec<Difference>),
    DoesNotBuild { output: String },
    CouldNotRun { why: String },
}

pub struct Bench {
    pub python: PathBuf,
    pub rustc: PathBuf,
}

impl Default for Bench {
    fn default() -> Bench {
        Bench {
            python: PathBuf::from("python3"),
            rustc: PathBuf::from("rustc"),
        }
    }
}

const ASK_THE_ORIGINAL: &str = r#"
def said(answer):
    if isinstance(answer, str):
        return "text " + "".join(
            letter if " " <= letter <= "~" and letter != "\\" else f"\\u{{{ord(letter):x}}}"
            for letter in answer
        )
    if isinstance(answer, int):
        return f"whole {answer}"
    if isinstance(answer, float):
        return "real nan" if math.isnan(answer) else "real " + struct.pack(">d", answer).hex()
    raise TypeError(f"no way to write down {answer!r}")


def ask(*given):
    try:
        answer = original(*given)
    except Exception as error:
        print("raises", type(error).__name__)
    else:
        print(said(answer))


"#;

const ASK_THE_PORT: &str = r#"
trait Answer {
    fn said(&self) -> String;
}

impl Answer for String {
    fn said(&self) -> String {
        let letters = self.chars().map(|letter| match letter {
            ' '..='~' if letter != '\\' => String::from(letter),
            _ => format!("\\u{{{:x}}}", u32::from(letter)),
        });
        format!("text {}", letters.collect::<String>())
    }
}

impl Answer for i64 {
    fn said(&self) -> String {
        format!("whole {self}")
    }
}

impl Answer for i128 {
    fn said(&self) -> String {
        format!("whole {self}")
    }
}

impl Answer for f64 {
    fn said(&self) -> String {
        if self.is_nan() {
            String::from("real nan")
        } else {
            format!("real {:016x}", self.to_bits())
        }
    }
}

impl<T: Answer> Answer for Result<T, &'static str> {
    fn said(&self) -> String {
        match self {
            Ok(answer) => answer.said(),
            Err(exception) => format!("raises {exception}"),
        }
    }
}

fn ask<T: Answer>(port: impl FnOnce() -> T + std::panic::UnwindSafe) {
    let answer = std::panic::catch_unwind(port);
    println!("{}", answer.map_or_else(|_| String::from("panics"), |answer| answer.said()));
}

"#;

impl Bench {
    pub fn judge(&self, function: &Function, port: &str, inputs: &[Input]) -> Verdict {
        self.run(function, port, inputs)
            .unwrap_or_else(|why| Verdict::CouldNotRun { why })
    }

    fn run(&self, function: &Function, port: &str, inputs: &[Input]) -> Result<Verdict, String> {
        if inputs.is_empty() {
            return Err(String::from("there are no inputs to compare on"));
        }
        let scratch =
            tempfile::tempdir().map_err(|error| format!("a scratch directory: {error}"))?;
        let original = self.ask_the_original(scratch.path(), function, inputs)?;
        if let Some(output) = self.build(scratch.path(), function, port, inputs)? {
            return Ok(Verdict::DoesNotBuild { output });
        }
        let program = scratch.path().join(PROGRAM);
        let port = answers(
            "the port",
            &run_in(scratch.path(), &program, &[] as &[&str])?,
            inputs,
        )?;
        let differences: Vec<Difference> = inputs
            .iter()
            .zip(original.into_iter().zip(port))
            .filter(|(_, (original, port))| original != port)
            .map(|(input, (original, port))| Difference {
                input,
                original,
                port,
            })
            .collect();
        Ok(if differences.is_empty() {
            Verdict::Same
        } else {
            Verdict::Different(differences)
        })
    }

    fn ask_the_original(
        &self,
        scratch: &Path,
        function: &Function,
        inputs: &[Input],
    ) -> Result<Vec<String>, String> {
        write_library(scratch).map_err(|error| format!("{}: {error}", scratch.display()))?;
        let name = function.name;
        let asked: String = inputs
            .iter()
            .map(|input| format!("ask({})\n", arguments(input, in_python)))
            .collect();
        let script = format!(
            "import math, struct, sys\nsys.path.insert(0, {SOURCES:?})\nfrom {PACKAGE}.{name} import {name} as original\n{ASK_THE_ORIGINAL}{asked}"
        );
        let ran = run_in(scratch, &self.python, &["-I", "-B", "-c", &script])?;
        answers("the original", &ran, inputs)
    }

    fn build(
        &self,
        scratch: &Path,
        function: &Function,
        port: &str,
        inputs: &[Input],
    ) -> Result<Option<String>, String> {
        let asked: String = inputs
            .iter()
            .map(|input| {
                format!(
                    "    ask(|| port::{}({}));\n",
                    function.name,
                    arguments(input, in_rust)
                )
            })
            .collect();
        let program = format!("mod port;\n{ASK_THE_PORT}fn main() {{\n{asked}}}\n");
        let built = self.compile(scratch, &[("port.rs", port), ("asks.rs", &program)])?;
        if built.status.success() {
            return Ok(None);
        }
        let empty = self.compile(scratch, &[("asks.rs", "fn main() {}\n")])?;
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

    fn compile(&self, scratch: &Path, files: &[(&str, &str)]) -> Result<Output, String> {
        for (name, code) in files {
            let path = scratch.join(name);
            std::fs::write(&path, code).map_err(|error| format!("{}: {error}", path.display()))?;
        }
        run_in(
            scratch,
            &self.rustc,
            &[
                "--edition",
                "2024",
                "--cap-lints",
                "allow",
                "-o",
                PROGRAM,
                "asks.rs",
            ],
        )
    }
}

const PROGRAM: &str = "asks";

fn run_in(dir: &Path, program: &Path, args: &[impl AsRef<OsStr>]) -> Result<Output, String> {
    Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("{}: {error}", program.display()))
}

fn stderr_of(ran: &Output) -> String {
    String::from_utf8_lossy(&ran.stderr).trim().to_owned()
}

fn answers(who: &str, ran: &Output, inputs: &[Input]) -> Result<Vec<String>, String> {
    let said = String::from_utf8_lossy(&ran.stdout);
    let answers: Vec<String> = said.lines().map(String::from).collect();
    if ran.status.success() && answers.len() == inputs.len() {
        return Ok(answers);
    }
    Err(format!(
        "{who} gave {} answers to {} inputs ({}): {}",
        answers.len(),
        inputs.len(),
        ran.status,
        stderr_of(ran)
    ))
}

fn arguments(input: Input, written: fn(&Value) -> String) -> String {
    input.iter().map(written).collect::<Vec<_>>().join(", ")
}

fn in_python(value: &Value) -> String {
    match value {
        Value::Text(text) => {
            let letters = text
                .chars()
                .map(|letter| format!("\\U{:08x}", u32::from(letter)));
            format!("\"{}\"", letters.collect::<String>())
        }
        Value::Whole(whole) => whole.to_string(),
        Value::Real(real) => format!(
            "struct.unpack(\">d\", bytes.fromhex(\"{:016x}\"))[0]",
            real.to_bits()
        ),
    }
}

fn in_rust(value: &Value) -> String {
    match value {
        Value::Text(text) => format!("{text:?}"),
        Value::Whole(whole) => whole.to_string(),
        Value::Real(real) => format!("f64::from_bits(0x{:016x})", real.to_bits()),
    }
}
