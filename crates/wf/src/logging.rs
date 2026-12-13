use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};

use anyhow::Context;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Layer, fmt};

pub const STATE_DIR_NAME: &str = ".wf";
pub const LOG_FILE: &str = "log.db";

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
        None => match main_checkout() {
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

pub fn main_checkout() -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .ok()
        .filter(|output| output.status.success());
    let common = output
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|common| PathBuf::from(common.trim()));
    match common {
        Some(common) if common.file_name().is_some_and(|name| name == ".git") => {
            common.parent().map(Path::to_path_buf)
        }
        _ => git_toplevel(),
    }
}

pub fn git_toplevel() -> Option<PathBuf> {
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

pub fn log_path(state_dir: &Path) -> PathBuf {
    state_dir.join(LOG_FILE)
}

#[must_use = "dropping the guard flushes the log before the command has run"]
pub struct LogGuard {
    _flushes_on_drop: (),
}

static DATABASE: Mutex<Option<logdb::Guard>> = Mutex::new(None);

fn flush_the_log() {
    let database = DATABASE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    drop(database);
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        flush_the_log();
    }
}

pub fn init(state_dir: &Path, verbosity: Verbosity, invocation: &str) -> anyhow::Result<LogGuard> {
    let path = log_path(state_dir);
    let shown = path.display().to_string();
    let (database_layer, database) = match logdb::open(&path, invocation.to_owned(), move |error| {
        crate::output::log_dropped(&shown, &error);
    }) {
        Ok((layer, guard)) => (Some(layer), Some(guard)),
        Err(error) => {
            crate::output::log_dropped(&path.display().to_string(), &error);
            (None, None)
        }
    };

    let stderr_layer = fmt::layer()
        .compact()
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .with_filter(verbosity.stderr_level());

    tracing_subscriber::registry()
        .with(database_layer)
        .with(stderr_layer)
        .try_init()
        .context("cannot install the log subscriber")?;

    *DATABASE.lock().unwrap_or_else(PoisonError::into_inner) = database;
    store::before_a_moved_store_ends(flush_the_log);
    Ok(LogGuard {
        _flushes_on_drop: (),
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
