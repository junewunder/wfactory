use std::io::{Error, Result};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

use crate::{command_in_world, until};

const OPENS_THE_STATE: &[&str] = &["tracker", "add", "one"];
const ASKS_FOR_THE_RUNNING_BUILD: &[&str] = &["status"];

pub fn keep_the_digest_of(
    apart_from_a_surrounding_factory: impl Fn(&Path) -> Command,
    cache: &Path,
) -> Result<()> {
    let aside = tempfile::tempdir()?;
    let program = || apart_from_a_surrounding_factory(aside.path());
    until_the_digest_of_can_be_kept(Path::new(program().get_program()))?;
    std::fs::write(aside.path().join("wf.toml"), "format = 1\n")?;
    let runs = |mut command: Command, args: &[&str]| {
        let ran = command
            .args(args)
            .current_dir(aside.path())
            .env("HOME", aside.path())
            .env("WF_STATE_DIR", aside.path().join("state"))
            .env("XDG_CACHE_HOME", cache)
            .output()?;
        if ran.status.success() {
            Ok(())
        } else {
            Err(Error::other(format!("{args:?}: {ran:?}")))
        }
    };
    runs(command_in_world("git", aside.path()), &["init", "-q"])?;
    runs(program(), OPENS_THE_STATE)?;
    runs(program(), ASKS_FOR_THE_RUNNING_BUILD)?;
    if cache.join("wf/builds").is_dir() {
        Ok(())
    } else {
        Err(Error::other(format!(
            "{ASKS_FOR_THE_RUNNING_BUILD:?} left no digest in {}: name a command here that asks for the running build",
            cache.display()
        )))
    }
}

pub fn until_the_digest_of_can_be_kept(executable: &Path) -> std::io::Result<()> {
    let changed = std::fs::metadata(executable)?.ctime();
    let aside = tempfile::tempdir()?;
    let probe = aside.path().join("probe");
    until("a file written now to be of a later second", || {
        std::fs::write(&probe, "now")
            .and_then(|()| std::fs::metadata(&probe))
            .is_ok_and(|probe| probe.mtime() > changed)
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::os::unix::fs::MetadataExt;

    use super::until_the_digest_of_can_be_kept;

    #[test]
    fn a_file_written_after_the_wait_is_of_a_later_second_than_the_executables_change() {
        let dir = tempfile::tempdir().unwrap();
        let [executable, later] = ["executable", "later"].map(|name| dir.path().join(name));
        std::fs::write(&executable, "just built").unwrap();
        until_the_digest_of_can_be_kept(&executable).unwrap();
        std::fs::write(&later, "").unwrap();
        let changed = std::fs::metadata(&executable).unwrap().ctime();
        assert!(std::fs::metadata(&later).unwrap().mtime() > changed);
    }
}
