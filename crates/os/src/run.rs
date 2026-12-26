use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use rustix::process::{Pid, Signal, kill_process_group};
use wait_timeout::ChildExt;

use crate::logged::logged_call;
use crate::{ForgetError, Unreachable};

#[expect(
    clippy::disallowed_methods,
    reason = "how long a call to the OS took is measured around the call, on the monotonic clock"
)]
pub fn call_began() -> Instant {
    Instant::now()
}

#[expect(
    clippy::disallowed_methods,
    reason = "every process of the machine adds its calls to one record, so each is dated by the clock they share"
)]
pub(crate) fn call_ended() -> Timestamp {
    Timestamp::now()
}

pub const SLOW_READ: Duration = Duration::from_secs(1);

pub(crate) const BEFORE_THE_JOBS_COMMAND: &str = "--";

pub const READ_VERBS: [&str; 2] = ["show", "list-units"];

pub struct Ran {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Ran {
    pub fn succeeded(&self) -> bool {
        self.code == Some(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    NoAnswer(String),
    Failed(String),
}

impl RunError {
    pub fn why(self) -> String {
        match self {
            RunError::NoAnswer(why) | RunError::Failed(why) => why,
        }
    }
}

impl RunError {
    pub(crate) fn not_forgotten_by(self, runner: &'static str) -> ForgetError {
        match self {
            RunError::NoAnswer(why) => ForgetError::NoAnswer { runner, why },
            RunError::Failed(why) => ForgetError::Failed { runner, why },
        }
    }

    pub(crate) fn unreachable(self, runner: &'static str) -> Unreachable {
        Unreachable {
            runner,
            why: self.why(),
        }
    }
}

pub fn run(program: &Path, args: &[OsString], limit: Duration) -> Result<Ran, RunError> {
    run_logged(program, args, limit, reads_only(args))
}

pub(crate) fn ask(program: &Path, args: &[OsString], limit: Duration) -> Result<Ran, RunError> {
    run_logged(program, args, limit, true)
}

fn run_logged(
    program: &Path,
    args: &[OsString],
    limit: Duration,
    only_reads: bool,
) -> Result<Ran, RunError> {
    let began = call_began();
    let ran = run_within(program, args, limit);
    let took = began.elapsed();
    let command = || logged_call(program, args);
    let took_ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
    match &ran {
        Err(error) => tracing::warn!(
            name: "os.run",
            command = command(),
            took_ms,
            failed = error.clone().why(),
            "os.run"
        ),
        Ok(done) if !only_reads || !done.succeeded() || took >= SLOW_READ => {
            tracing::debug!(name: "os.run", command = command(), code = done.code, took_ms, "os.run");
        }
        Ok(_) => {}
    }
    ran
}

pub fn reads_only(args: &[OsString]) -> bool {
    args.iter()
        .map(|arg| arg.to_string_lossy())
        .find(|arg| !arg.starts_with('-'))
        .is_some_and(|verb| READ_VERBS.contains(&verb.as_ref()))
}

pub fn version_on_path(program: &str) -> Option<Ran> {
    version_of(Path::new(program), Duration::from_secs(2)).ok()
}

pub fn version_of(program: &Path, limit: Duration) -> Result<Ran, RunError> {
    run_within(program, &["--version".into()], limit)
}

pub fn run_given_only(
    env: &BTreeMap<String, String>,
    dir: &Path,
    program: &Path,
    args: &[OsString],
    limit: Duration,
) -> Result<Ran, RunError> {
    let mut command = Command::new(program);
    command.args(args).current_dir(dir).env_clear().envs(env);
    ran_within(command, || without_the_jobs_command(program, args), limit)
}

const A_GROUP_OF_ITS_OWN: i32 = 0;
const END_OF_THE_OUTPUT_BYTES: u64 = 64 * 1024;

pub struct RanInAGroup {
    pub code: Option<i32>,
    pub output_tail: String,
}

pub fn run_in_a_group(
    env: &BTreeMap<String, String>,
    dir: &Path,
    command: &[String],
    limit: Duration,
) -> Result<RanInAGroup, RunError> {
    let Some((program, args)) = command.split_first() else {
        return Err(RunError::Failed(String::from("there is no command to run")));
    };
    let failed = |what: &str, error: std::io::Error| {
        RunError::Failed(format!("cannot {what} {program}: {error}"))
    };
    let mut output = tempfile::tempfile().map_err(|error| failed("keep the output of", error))?;
    let shared = || {
        output
            .try_clone()
            .map_err(|error| failed("keep the output of", error))
    };
    let mut child = Command::new(crate::program_in_dir(&OsString::from(program), dir))
        .args(args)
        .current_dir(dir)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(shared()?)
        .stderr(shared()?)
        .process_group(A_GROUP_OF_ITS_OWN)
        .spawn()
        .map_err(|error| failed("run", error))?;
    let group = Pid::from_child(&child);
    let waited = child.wait_timeout(limit);
    let _ = kill_process_group(group, Signal::KILL);
    let status = match waited {
        Ok(Some(status)) => status,
        Ok(None) => {
            let _ = child.wait();
            return Err(RunError::NoAnswer(format!(
                "{program} gave no answer within {limit:?}"
            )));
        }
        Err(error) => {
            let _ = child.wait();
            return Err(failed("wait for", error));
        }
    };
    let mut tail = Vec::new();
    output
        .metadata()
        .and_then(|file| {
            let from = file.len().saturating_sub(END_OF_THE_OUTPUT_BYTES);
            output.seek(SeekFrom::Start(from))
        })
        .and_then(|_| {
            (&mut output)
                .take(END_OF_THE_OUTPUT_BYTES)
                .read_to_end(&mut tail)
        })
        .map_err(|error| failed("read the output of", error))?;
    Ok(RanInAGroup {
        code: status.code(),
        output_tail: String::from_utf8_lossy(&tail).into_owned(),
    })
}

fn run_within(program: &Path, args: &[OsString], limit: Duration) -> Result<Ran, RunError> {
    let mut command = Command::new(program);
    command.args(args);
    ran_within(command, || without_the_jobs_command(program, args), limit)
}

pub(crate) fn run_in_english(
    program: &Path,
    args: &[OsString],
    limit: Duration,
) -> Result<Ran, RunError> {
    let mut command = Command::new(program);
    command.args(args).env("LC_ALL", "C");
    ran_within(command, || without_the_jobs_command(program, args), limit)
}

fn ran_within(
    mut command: Command,
    shown: impl Fn() -> String,
    limit: Duration,
) -> Result<Ran, RunError> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| RunError::Failed(format!("cannot run {}: {error}", shown())))?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let status = match child.wait_timeout(limit) {
        Ok(Some(status)) => status,
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RunError::NoAnswer(format!(
                "{} gave no answer within {limit:?}",
                shown()
            )));
        }
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RunError::Failed(format!(
                "cannot wait for {}: {error}",
                shown()
            )));
        }
    };
    let collect = |receiver: mpsc::Receiver<String>| {
        receiver.recv_timeout(limit).map_err(|_| {
            RunError::Failed(format!("{} kept its output open past {limit:?}", shown()))
        })
    };
    Ok(Ran {
        code: status.code(),
        stdout: collect(stdout)?,
        stderr: collect(stderr)?,
    })
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    match pipe {
        None => {
            let _ = sender.send(String::new());
        }
        Some(mut pipe) => {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
            });
        }
    }
    receiver
}

fn without_the_jobs_command(program: &Path, args: &[OsString]) -> String {
    match args.iter().position(|arg| arg == BEFORE_THE_JOBS_COMMAND) {
        Some(at) => format!(
            "{} (the job's command, {} words)",
            logged_call(program, &args[..=at]),
            args.len() - at - 1
        ),
        None => logged_call(program, args),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tracing::field::{Field, Visit};
    use tracing_subscriber::Layer;
    use tracing_subscriber::layer::Context;

    use super::{RunError, SLOW_READ, reads_only, run};

    #[derive(Clone, Default)]
    struct Logged(Arc<Mutex<Vec<String>>>);

    struct Fields(Vec<String>);

    impl Visit for Fields {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.push(format!("{}={value:?}", field.name()));
        }
    }

    impl<S: tracing::Subscriber> Layer<S> for Logged {
        fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
            let mut fields = Fields(Vec::new());
            event.record(&mut fields);
            self.0.lock().unwrap().push(format!(
                "{} {}",
                event.metadata().name(),
                fields.0.join(" ")
            ));
        }
    }

    fn logged_running(script: &str, args: &[&str]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let program: PathBuf = dir.path().join("systemctl");
        crate::write_program(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        let logged = Logged::default();
        test_log::captured_by(logged.clone(), || {
            let _ = run(&program, &args, Duration::from_secs(5));
        });
        logged.0.lock().unwrap().clone()
    }

    #[test]
    fn an_error_names_the_job_and_leaves_its_command_out() {
        let dir = tempfile::tempdir().unwrap();
        let slow = dir.path().join("systemd-run");
        crate::write_program(&slow, "#!/bin/sh\nsleep 5\n").unwrap();
        let nowhere = dir.path().join("nowhere");
        let args: Vec<OsString> = ["--unit", "wf-1", "--", "claude", "a whole prompt"]
            .iter()
            .map(OsString::from)
            .collect();
        for program in [slow, nowhere] {
            let Err(error) = run(&program, &args, Duration::from_millis(50)) else {
                panic!("{} answered", program.display());
            };
            let why = match error {
                RunError::NoAnswer(why) | RunError::Failed(why) => why,
            };
            assert!(
                why.contains("--unit wf-1 -- (the job's command, 2 words)"),
                "{why}"
            );
            assert!(!why.contains("prompt"), "{why}");
        }
    }

    const SHOW: [&str; 4] = ["--user", "show", "-p", "MainPID"];

    #[test]
    fn a_read_that_answers_quickly_writes_no_row() {
        assert_eq!(logged_running("exit 0", &SHOW), Vec::<String>::new());
    }

    #[test]
    fn a_read_that_fails_writes_its_row_with_its_code() {
        let rows = logged_running("exit 1", &SHOW);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].contains("code=1"), "{rows:?}");
    }

    #[test]
    fn a_read_slower_than_a_slow_read_writes_its_row_with_how_long_it_took() {
        let rows = logged_running(&format!("sleep {}.2", SLOW_READ.as_secs()), &SHOW);
        assert_eq!(rows.len(), 1, "{rows:?}");
        let took_ms: u64 = rows[0]
            .split_whitespace()
            .find_map(|field| field.strip_prefix("took_ms="))
            .unwrap()
            .parse()
            .unwrap();
        assert!(took_ms >= 1_000, "{rows:?}");
    }

    #[test]
    fn a_read_that_gives_no_answer_writes_why() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("systemctl");
        crate::write_program(&program, "#!/bin/sh\nsleep 5\n").unwrap();
        let logged = Logged::default();
        let args: Vec<OsString> = SHOW.iter().map(OsString::from).collect();
        test_log::captured_by(logged.clone(), || {
            let _ = run(&program, &args, Duration::from_millis(100));
        });
        let rows = logged.0.lock().unwrap().clone();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].contains("gave no answer"), "{rows:?}");
    }

    #[test]
    fn a_command_that_changes_something_writes_its_row_even_when_it_succeeds() {
        let rows = logged_running("exit 0", &["--user", "stop", "--no-block", "wf-x.service"]);
        assert_eq!(rows.len(), 1, "{rows:?}");
    }

    #[test]
    fn a_long_argument_is_cut_in_the_row_of_a_call_that_worked_and_of_one_that_could_not_run() {
        let prompt = "Greet the world. ".repeat(4_000);
        let args = ["--unit", "wf-x", "--", "claude", &prompt, "--model", "opus"];
        let worked = logged_running("exit 0", &args);
        let logged = Logged::default();
        test_log::captured_by(logged.clone(), || {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let _ = run(
                "/nonexistent/systemd-run".as_ref(),
                &args,
                Duration::from_secs(5),
            );
        });
        let failed = logged.0.lock().unwrap().clone();
        for rows in [worked, failed] {
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert!(rows[0].len() < 1_000, "{rows:?}");
            assert!(rows[0].contains(") --model opus"), "{rows:?}");
        }
    }

    #[test]
    fn only_show_and_list_units_are_reads() {
        let args = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(reads_only(&args(&["--user", "show", "-p", "X", "u"])));
        assert!(reads_only(&args(&["--user", "list-units", "--all", "u"])));
        assert!(!reads_only(&args(&["--user", "reset-failed", "u"])));
        assert!(!reads_only(&args(&["--user", "daemon-reload"])));
    }
}
