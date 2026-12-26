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
    told_holder(lock, os::read_flock_holders(lock), std::process::id())
}

fn told_holder(lock: &Path, read: std::io::Result<os::FlockHolders>, asks: u32) -> String {
    let unnamed = format!("a process that holds {}", lock.display());
    let holders = match read {
        Ok(holders) => holders,
        Err(error) => return format!("{unnamed} (cannot tell which: {error})"),
    };
    if let Some(pid) = holders.holding.first() {
        return process(*pid);
    }
    let others: Vec<String> = holders
        .holding_or_waiting
        .into_iter()
        .filter(|pid| *pid != asks)
        .map(process)
        .collect();
    if others.is_empty() {
        unnamed
    } else {
        others.join(" or ")
    }
}

fn process(pid: u32) -> String {
    match jobs::job_runner()
        .ok()
        .and_then(|runner| runner.job_of_process(pid))
    {
        Some(job) => format!("process {pid} (job {job})"),
        None => format!("process {pid}"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::told_holder;

    #[test]
    fn who_works_a_trial_is_never_the_process_that_asks_and_a_failed_reading_is_told() {
        let (asks, works, also_asks) = (u32::MAX, u32::MAX - 1, u32::MAX - 2);
        let told = |read| told_holder(Path::new("/w/t.lock"), read, asks);
        let open_in = |pids: &[u32]| {
            Ok(os::FlockHolders {
                holding_or_waiting: pids.to_vec(),
                ..os::FlockHolders::default()
            })
        };
        assert_eq!(told(open_in(&[works, asks])), format!("process {works}"));
        assert_eq!(
            told(open_in(&[works, also_asks, asks])),
            format!("process {works} or process {also_asks}")
        );
        assert_eq!(told(open_in(&[asks])), "a process that holds /w/t.lock");
        assert_eq!(
            told(Err(std::io::Error::other("no lsof"))),
            "a process that holds /w/t.lock (cannot tell which: no lsof)"
        );
    }
}
