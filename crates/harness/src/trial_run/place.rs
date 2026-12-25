use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use wf::anyhow::{Context, Result, bail};

#[derive(Debug)]
pub struct Place {
    pub at: PathBuf,
    _held_while_worked: File,
}

impl Place {
    pub fn hold(worlds: &Path, name: &str, trial: &str) -> Result<Place> {
        std::fs::create_dir_all(worlds)
            .with_context(|| format!("cannot create {}", worlds.display()))?;
        let lock = worlds.join(format!("{name}.lock"));
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock)
            .with_context(|| format!("cannot open {}", lock.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(Place {
                at: worlds.join(name),
                _held_while_worked: file,
            }),
            Err(TryLockError::WouldBlock) => bail!(
                "{trial} is being worked by {}: wait for it to end, then run this again to see the record",
                holder_of(&lock)
            ),
            Err(TryLockError::Error(error)) => {
                Err(error).with_context(|| format!("cannot lock {}", lock.display()))
            }
        }
    }

    pub fn clear(&self) -> Result<()> {
        if !self.at.exists() {
            return Ok(());
        }
        tracing::info!(name: "trial.starts_over", path = %self.at.display(), "trial.starts_over");
        std::fs::remove_dir_all(&self.at).with_context(|| {
            format!(
                "cannot remove {}, where a runner stopped before any session began",
                self.at.display()
            )
        })
    }
}

fn holder_of(lock: &Path) -> String {
    let holders = os::read_flock_holders(lock).unwrap_or_default();
    match holders.holding.first() {
        None => format!("a process that holds {}", lock.display()),
        Some(pid) => match jobs::job_runner()
            .ok()
            .and_then(|runner| runner.job_of_process(*pid))
        {
            Some(job) => format!("process {pid} (job {job})"),
            None => format!("process {pid}"),
        },
    }
}
