use std::ffi::{OsStr, OsString};
use std::io::{Error, ErrorKind, Result};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

const COMPILED: &str = concat!(env!("OUT_DIR"), "/counter");
const STARTERS: [&str; 2] = ["systemctl", "systemd-run"];
const REAL: &str = "real";
const CALLS: &str = "calls";

#[derive(Debug)]
pub struct Counter {
    folder: PathBuf,
}

impl Counter {
    pub fn in_folder(folder: &Path, path: &OsStr) -> Result<Counter> {
        std::fs::create_dir_all(folder.join(REAL))?;
        for starter in STARTERS {
            let real = std::env::split_paths(path)
                .map(|folder| folder.join(starter))
                .find(|program| program.is_file())
                .ok_or_else(|| Error::other(format!("{starter} is not on PATH")))?;
            symlink(std::path::absolute(real)?, folder.join(REAL).join(starter))?;
            symlink(COMPILED, folder.join(starter))?;
        }
        Ok(Counter {
            folder: folder.to_path_buf(),
        })
    }

    pub fn first_on(&self, path: &OsStr) -> Result<OsString> {
        let after = std::env::split_paths(path);
        std::env::join_paths(std::iter::once(self.folder.clone()).chain(after))
            .map_err(Error::other)
    }

    pub fn services_started(&self) -> Result<usize> {
        match std::fs::read_to_string(self.folder.join(CALLS)) {
            Ok(calls) => Ok(calls.lines().count()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "runs a counter of the calls to systemd, which is built only for Linux"
    )]
    fn a_failed_start_and_a_second_try_count_once_for_each_call_and_a_question_counts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("the real one's");
        for starter in STARTERS {
            os::write_program(
                real.join(starter),
                "#!/bin/sh\necho \"${0##*/} $*\"\nexit 3\n",
            )
            .unwrap();
        }
        let outer = Counter::in_folder(&dir.path().join("outer"), real.as_os_str()).unwrap();
        let path = outer.first_on(real.as_os_str()).unwrap();
        let inner = Counter::in_folder(&dir.path().join("inner"), &path).unwrap();
        let linked = dir.path().join("linked");
        std::fs::create_dir(&linked).unwrap();
        for starter in STARTERS {
            symlink(inner.folder.join(starter), linked.join(starter)).unwrap();
        }
        for (starter, words, counts) in [
            ("systemd-run", "--user --unit=a -- true --version", 1),
            ("systemd-run", "--user --unit=a -- true --version", 1),
            ("systemd-run", "--user --unit a true --help", 1),
            ("systemd-run", "--version", 0),
            ("systemctl", "--user start --no-block a.service", 1),
            ("systemctl", "--user restart a b.service", 2),
            ("systemctl", "--user start wf.slice", 0),
            ("systemctl", "--user restart a.timer", 0),
            ("systemctl", "--user show start", 0),
            ("systemctl", "--user stop a.service", 0),
        ] {
            let before = [&inner, &outer].map(|counter| counter.services_started().unwrap());
            let asked = Command::new(linked.join(starter))
                .args(words.split(' '))
                .output()
                .unwrap();
            assert_eq!(asked.status.code(), Some(3), "{starter} {words}");
            assert_eq!(
                String::from_utf8(asked.stdout).unwrap(),
                format!("{starter} {words}\n")
            );
            let after = [&inner, &outer].map(|counter| counter.services_started().unwrap());
            assert_eq!(
                after,
                before.map(|before| before + counts),
                "called through a link a test made, the check that ran the test counts, and so does one around that check: {starter} {words}"
            );
        }
    }
}
