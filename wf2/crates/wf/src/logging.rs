use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::format::FmtSpan;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Layer, fmt};

pub const STATE_DIR_NAME: &str = ".wf";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verbosity {
    pub verbose: u8,
    pub quiet: bool,
}

impl Verbosity {
    pub fn stderr_level(self) -> LevelFilter {
        match (self.quiet, self.verbose) {
            (true, _) => LevelFilter::WARN,
            (false, 0) => LevelFilter::INFO,
            (false, 1) => LevelFilter::DEBUG,
            (false, _) => LevelFilter::TRACE,
        }
    }
}

pub fn resolve_state_dir(flag_or_env: Option<&Path>) -> anyhow::Result<PathBuf> {
    let dir = match flag_or_env {
        Some(dir) => dir.to_path_buf(),
        None => match git_toplevel() {
            Some(top) => top.join(STATE_DIR_NAME),
            None => std::env::current_dir()
                .context("cannot read the current directory")?
                .join(STATE_DIR_NAME),
        },
    };
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("cannot create the state directory {}", dir.display()))?;
    Ok(dir)
}

fn git_toplevel() -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let top = String::from_utf8(output.stdout).ok()?;
    let top = top.trim();
    if top.is_empty() {
        None
    } else {
        Some(PathBuf::from(top))
    }
}

pub fn log_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("log")
}

#[must_use = "dropping the guard stops the file log before the command has run"]
pub struct LogGuard {
    _file_writer: WorkerGuard,
}

pub fn init(state_dir: &Path, verbosity: Verbosity) -> anyhow::Result<LogGuard> {
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("wf")
        .filename_suffix("jsonl")
        .build(log_dir(state_dir))
        .with_context(|| format!("cannot open the log in {}", log_dir(state_dir).display()))?;
    let (file_writer, guard) = tracing_appender::non_blocking(appender);

    let file_layer = fmt::layer()
        .json()
        .with_current_span(true)
        .with_span_list(true)
        .with_span_events(FmtSpan::CLOSE)
        .with_writer(file_writer)
        .with_filter(LevelFilter::TRACE);

    let stderr_layer = fmt::layer()
        .compact()
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .with_filter(verbosity.stderr_level());

    tracing_subscriber::registry()
        .with(file_layer)
        .with(stderr_layer)
        .try_init()
        .context("cannot install the log subscriber")?;

    Ok(LogGuard {
        _file_writer: guard,
    })
}

#[cfg(test)]
mod tests {
    use tracing_subscriber::filter::LevelFilter;

    use super::Verbosity;

    #[test]
    fn verbosity_picks_the_stderr_level() {
        let level = |verbose, quiet| Verbosity { verbose, quiet }.stderr_level();
        assert_eq!(level(0, false), LevelFilter::INFO);
        assert_eq!(level(1, false), LevelFilter::DEBUG);
        assert_eq!(level(2, false), LevelFilter::TRACE);
        assert_eq!(level(0, true), LevelFilter::WARN);
    }

    #[test]
    fn a_given_state_dir_is_created() {
        let temp = tempfile::tempdir().unwrap();
        let wanted = temp.path().join("nested").join("state");
        let resolved = super::resolve_state_dir(Some(&wanted)).unwrap();
        assert_eq!(resolved, wanted);
        assert!(wanted.is_dir());
    }
}
