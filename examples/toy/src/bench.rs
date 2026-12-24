use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::Duration;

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

const RUN_THE_TESTS: &str = "import signal, sys, unittest
processor_time, real_time = map(float, sys.argv[1:])
signal.setitimer(signal.ITIMER_REAL, real_time)
signal.setitimer(signal.ITIMER_PROF, processor_time)
unittest.main(module=None, argv=['toy', 'discover', '-s', 'tests'])
";

impl Bench {
    pub fn judge(&self, function: &Function, code: &str, tests: Tests) -> Verdict {
        self.run(function, code, tests)
            .unwrap_or_else(|why| Verdict::CouldNotRun { why })
    }

    fn run(&self, function: &Function, code: &str, tests: Tests) -> Result<Verdict, String> {
        let scratch_in = self
            .scratch_in
            .canonicalize()
            .map_err(|error| format!("{}: {error}", self.scratch_in.display()))?;
        if let Some(tree) = scratch_in
            .ancestors()
            .find(|parent| parent.join(".git").exists())
        {
            return Err(format!(
                "{} is inside the work tree {}, where a worker could read the tests: point TMPDIR or Bench::scratch_in outside it",
                scratch_in.display(),
                tree.display()
            ));
        }
        let scratch = tempfile::tempdir_in(&scratch_in)
            .map_err(|error| format!("{}: {error}", scratch_in.display()))?;
        let body = match tests {
            Tests::Ordinary => function.tests,
            Tests::Stricter => function.stricter_tests,
        };
        lay_out(scratch.path(), function, code, body)
            .map_err(|error| format!("{}: {error}", scratch.path().display()))?;
        let ran = Command::new(&self.python)
            .args(["-I", "-B", "-c", RUN_THE_TESTS])
            .args(
                [self.processor_time, self.real_time].map(|limit| limit.as_secs_f64().to_string()),
            )
            .env("NO_COLOR", "1")
            .current_dir(scratch.path())
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("{}: {error}", self.python.display()))?;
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

    fn limit_that_ended(&self, status: ExitStatus) -> Option<String> {
        match status.signal()? {
            SIGPROF => Some(format!("{:?} of processor time", self.processor_time)),
            SIGALRM => Some(format!("{:?} of real time", self.real_time)),
            _ => None,
        }
    }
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
