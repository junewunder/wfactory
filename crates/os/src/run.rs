use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use wait_timeout::ChildExt;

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

impl From<RunError> for crate::ForgetError {
    fn from(error: RunError) -> crate::ForgetError {
        match error {
            RunError::NoAnswer(why) => crate::ForgetError::NoAnswer { why },
            RunError::Failed(why) => crate::ForgetError::Failed { why },
        }
    }
}

pub fn run(program: &Path, args: &[OsString], limit: Duration) -> Result<Ran, RunError> {
    let shown = || format!("{} {}", program.display(), shown_args(args));
    let mut child = Command::new(program)
        .args(args)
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
    let ran = Ran {
        code: status.code(),
        stdout: collect(stdout)?,
        stderr: collect(stderr)?,
    };
    tracing::debug!(name: "os.run", command = shown(), code = ran.code, "os.run");
    Ok(ran)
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

fn shown_args(args: &[OsString]) -> String {
    args.iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}
