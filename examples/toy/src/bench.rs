use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::time::Duration;

use serde::Deserialize;

use crate::Function;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Implementation {
    pub name: &'static str,
    pub code: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wrong {
    pub implementation: Implementation,
    pub mistake: &'static str,
    pub own_tests: OwnTests,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnTests {
    Catch,
    Miss,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tests {
    Ordinary,
    Stricter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail { output: String },
    CouldNotRun { why: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inputs<'a> {
    pub listed_by: &'a str,
    pub given: Given,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Given {
    AsArguments,
    AsFilesAndFoldersThenArguments,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownDisagreement {
    pub between: [&'static str; 2],
    pub input: &'static str,
    pub why: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Comparison {
    Same,
    Different {
        first_input: String,
        answers: [String; 2],
        differences: usize,
    },
    CouldNotRun {
        why: String,
    },
}

#[derive(Deserialize)]
struct Compared {
    differences: usize,
    first: Option<(String, [String; 2])>,
}

pub struct Bench {
    pub python: PathBuf,
    pub scratch_in: PathBuf,
    pub processor_time: Duration,
    pub real_time: Duration,
}

impl Default for Bench {
    fn default() -> Bench {
        Bench {
            python: PathBuf::from("python3"),
            scratch_in: std::env::temp_dir(),
            processor_time: Duration::from_secs(20),
            real_time: Duration::from_secs(5 * 60),
        }
    }
}

const SIGALRM: i32 = 14;
const SIGPROF: i32 = 27;

const LIMIT_THE_TIME: &str = "import signal, sys
processor_time, real_time = map(float, sys.argv[1:])
signal.setitimer(signal.ITIMER_REAL, real_time)
signal.setitimer(signal.ITIMER_PROF, processor_time)
";

const RUN_THE_TESTS: &str = "import unittest
unittest.main(module=None, argv=['toy', 'discover', '-s', 'tests'])
";

const ASKED: &str = "asked.json";

const COMPARE_THE_ANSWERS: &str = "import copy, itertools, json, os, tempfile

with open('asked.json', 'rb') as file:
    asked = json.load(file)


def loaded(code):
    names = {'__name__': 'toy'}
    exec(code, names)
    return names[asked['function']]


def answer(function, *arguments):
    try:
        return repr(function(*arguments))
    except Exception as error:
        return f'raises {type(error).__name__}'


def answer_in_a_folder(function, files, folders, *arguments):
    with tempfile.TemporaryDirectory(dir=os.getcwd()) as folder:
        for name in folders:
            os.mkdir(os.path.join(folder, name))
        for name in files:
            with open(os.path.join(folder, name), 'w') as file:
                file.write(name)
        answered = answer(function, folder, *arguments)
        left = []
        for name in sorted(os.listdir(folder)):
            path = os.path.join(folder, name)
            if os.path.isdir(path):
                left.append(f'folder {name!r}')
            else:
                with open(path) as file:
                    left.append(f'{name!r} holding {file.read()!r}')
        return f'{answered}, leaving [{\", \".join(left)}]'


ask = answer_in_a_folder if asked['in_a_folder'] else answer
functions = [loaded(code) for code in asked['codes']]
inputs = list(eval(asked['listed_by'], {'itertools': itertools}))
if not inputs:
    sys.exit('there are no inputs to compare on')
differences = 0
first = None
for given in inputs:
    answers = [ask(function, *copy.deepcopy(given)) for function in functions]
    if answers[0] != answers[1]:
        differences += 1
        first = first or [', '.join(map(repr, given)), answers]
print()
print(json.dumps({'differences': differences, 'first': first}))
";

impl Bench {
    pub fn judge(&self, function: &Function, code: &str, tests: Tests) -> Verdict {
        self.run(function, code, tests)
            .unwrap_or_else(|why| Verdict::CouldNotRun { why })
    }

    fn run(&self, function: &Function, code: &str, tests: Tests) -> Result<Verdict, String> {
        let scratch = self.scratch()?;
        let body = match tests {
            Tests::Ordinary => function.tests,
            Tests::Stricter => function.stricter_tests,
        };
        lay_out(scratch.path(), function, code, body)
            .map_err(|error| format!("{}: {error}", scratch.path().display()))?;
        let ran = self.python_in(scratch.path(), RUN_THE_TESTS)?;
        let output = String::from_utf8_lossy(&ran.stderr).trim().to_owned();
        let summary = output.lines().last().unwrap_or_default();
        if ran.status.success() && summary == "OK" {
            Ok(Verdict::Pass)
        } else if ran.status.code() == Some(1) && summary.starts_with("FAILED (") {
            Ok(Verdict::Fail { output })
        } else if let Some(limit) = self.limit_that_ended(ran.status) {
            Ok(Verdict::Fail {
                output: format!("{output}\nthe tests did not end within {limit}")
                    .trim_start()
                    .to_owned(),
            })
        } else {
            Err(format!(
                "the tests gave no verdict ({}): {output}",
                ran.status
            ))
        }
    }

    pub fn compare(
        &self,
        function: &Function,
        codes: [&str; 2],
        inputs: &Inputs<'_>,
    ) -> Comparison {
        match self.answers_compared(function, codes, inputs) {
            Err(why) => Comparison::CouldNotRun { why },
            Ok(Compared { first: None, .. }) => Comparison::Same,
            Ok(Compared {
                differences,
                first: Some((first_input, answers)),
            }) => Comparison::Different {
                first_input,
                answers,
                differences,
            },
        }
    }

    fn answers_compared(
        &self,
        function: &Function,
        codes: [&str; 2],
        inputs: &Inputs<'_>,
    ) -> Result<Compared, String> {
        let scratch = self.scratch()?;
        let asked = wf::json!({
            "function": function.name,
            "codes": codes,
            "listed_by": inputs.listed_by,
            "in_a_folder": inputs.given == Given::AsFilesAndFoldersThenArguments,
        });
        std::fs::write(scratch.path().join(ASKED), asked.to_string())
            .map_err(|error| format!("{}: {error}", scratch.path().display()))?;
        let ran = self.python_in(scratch.path(), COMPARE_THE_ANSWERS)?;
        if let Some(limit) = self.limit_that_ended(ran.status) {
            return Err(format!("the comparison did not end within {limit}"));
        }
        let no_answer = |why: &dyn std::fmt::Display| {
            format!(
                "the comparison gave no answer ({}): {why}: {}",
                ran.status,
                String::from_utf8_lossy(&ran.stderr).trim()
            )
        };
        if !ran.status.success() {
            return Err(no_answer(&"python stopped"));
        }
        let printed = String::from_utf8_lossy(&ran.stdout);
        printed
            .lines()
            .last()
            .unwrap_or_default()
            .parse::<wf::Value>()
            .and_then(Compared::deserialize)
            .map_err(|error| no_answer(&error))
    }

    fn scratch(&self) -> Result<tempfile::TempDir, String> {
        let scratch_in = self
            .scratch_in
            .canonicalize()
            .map_err(|error| format!("{}: {error}", self.scratch_in.display()))?;
        if let Some(tree) = scratch_in.ancestors().find(|parent| is_work_tree(parent)) {
            return Err(format!(
                "{} is inside the work tree {}, where a worker could read the tests: point TMPDIR or Bench::scratch_in outside it",
                scratch_in.display(),
                tree.display()
            ));
        }
        tempfile::tempdir_in(&scratch_in)
            .map_err(|error| format!("{}: {error}", scratch_in.display()))
    }

    fn python_in(&self, scratch: &Path, program: &str) -> Result<Output, String> {
        Command::new(&self.python)
            .args(["-I", "-B", "-c", &format!("{LIMIT_THE_TIME}{program}")])
            .args(
                [self.processor_time, self.real_time].map(|limit| limit.as_secs_f64().to_string()),
            )
            .env("NO_COLOR", "1")
            .current_dir(scratch)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("{}: {error}", self.python.display()))
    }

    fn limit_that_ended(&self, status: ExitStatus) -> Option<String> {
        match status.signal()? {
            SIGPROF => Some(format!("{:?} of processor time", self.processor_time)),
            SIGALRM => Some(format!("{:?} of real time", self.real_time)),
            _ => None,
        }
    }
}

fn is_work_tree(folder: &Path) -> bool {
    let git = folder.join(".git");
    let is_empty_folder = git
        .read_dir()
        .is_ok_and(|mut entries| entries.next().is_none());
    git.exists() && !is_empty_folder
}

fn lay_out(scratch: &Path, function: &Function, code: &str, body: &str) -> std::io::Result<()> {
    let package = scratch.join("src").join("toy");
    let tests = scratch.join("tests");
    std::fs::create_dir_all(&package)?;
    std::fs::create_dir_all(&tests)?;
    std::fs::write(package.join("__init__.py"), "")?;
    std::fs::write(package.join(format!("{}.py", function.name)), code)?;
    std::fs::write(
        tests.join(format!("test_{}.py", function.name)),
        function.test_file_holding(body),
    )
}
