use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, Instant};

pub const PATIENCE: Duration = Duration::from_secs(300);
const LOOK: Duration = Duration::from_millis(20);

#[macro_export]
macro_rules! wait_in_sh {
    (until $condition:literal, $what:literal) => {
        concat!(
            "waits_until=$(($(date +%s) + 300)); until ",
            $condition,
            "; do if [ \"$(date +%s)\" -ge \"$waits_until\" ]; then echo 'waited 5 minutes in vain: ",
            $what,
            "' >&2; exit 1; fi; sleep 0.05; done"
        )
    };
}

pub fn until(what: &str, done: impl Fn() -> bool) {
    until_within(PATIENCE, what, done);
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

#[expect(
    clippy::disallowed_methods,
    reason = "a test waiting on real processes measures its deadline on the clock"
)]
fn until_within(patience: Duration, what: &str, done: impl Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(
            began.elapsed() < patience,
            "waited {patience:?} in vain: {what}"
        );
        std::thread::sleep(LOOK);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::process::{Command, Output};

    use super::*;

    const NEVER: &str = wait_in_sh!(until "[ -e '/nowhere/go' ]", "the go");

    fn sh(script: &str) -> Output {
        Command::new("sh").args(["-c", script]).output().unwrap()
    }

    #[test]
    fn a_wait_ends_with_what_it_waited_for_when_that_never_comes() {
        let patience = format!("+ {})", PATIENCE.as_secs());
        assert!(NEVER.contains(&patience), "{NEVER}");
        let ended = sh(&NEVER.replace(&patience, "+ 1)"));
        assert_eq!(ended.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(ended.stderr).unwrap(),
            "waited 5 minutes in vain: the go\n"
        );
        let panicked =
            std::panic::catch_unwind(|| until_within(Duration::ZERO, "the go", || false));
        assert_eq!(
            panicked.unwrap_err().downcast_ref::<String>().unwrap(),
            "waited 0ns in vain: the go"
        );
    }

    #[test]
    fn a_script_goes_on_once_the_condition_holds() {
        let script = concat!(wait_in_sh!(until "[ -d / ]", "the root"), "; echo on");
        assert_eq!(sh(script).stdout, b"on\n");
        until("nothing", || true);
    }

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
