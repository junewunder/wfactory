use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;

pub const STARTS_REFUSED: &str = "starts-refused";
pub const STARTS_SLOW: &str = "starts-slow";
pub const SLOW_START: Duration = Duration::from_secs(2);
pub const REFUSAL: &str = "Failed to start transient service unit: Message recipient disconnected from message bus without replying";

const STARTER: &str = "systemd-run";
const SHIM_DIR: &str = "bin";

pub fn starter_on(path: &OsString) -> anyhow::Result<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(STARTER))
        .find(|program| program.is_file())
        .with_context(|| {
            format!("no directory on PATH holds {STARTER}, which starts the toy's jobs")
        })
}

pub fn path_through_the_shim(root: &Path, path: &OsString) -> anyhow::Result<OsString> {
    let dirs = std::iter::once(root.join(SHIM_DIR)).chain(std::env::split_paths(path));
    Ok(std::env::join_paths(dirs)?)
}

pub fn put_shim_ahead_of(starter: &Path, root: &Path) -> anyhow::Result<()> {
    std::os::unix::fs::symlink(starter, root.join(STARTER))
        .with_context(|| format!("cannot link {} into the run", starter.display()))?;
    os::write_program(
        root.join(SHIM_DIR).join(STARTER),
        format!(
            r#"#!/bin/bash
set -eu
root="${{0%/*}}/.."
if [ -e "$root/{STARTS_REFUSED}" ]; then
  echo '{REFUSAL}' >&2
  exit 1
fi
if [ -e "$root/{STARTS_SLOW}" ]; then sleep {}; fi
exec "$root/{STARTER}" "$@"
"#,
            SLOW_START.as_secs_f64()
        ),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Lines, Write};
    use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

    use super::*;
    use crate::fault::{Fault, Inject, Injection, Struck, does_to_a_run_in, named};

    const ARGS: [&str; 3] = ["--version", "two words", "$HOME *"];

    struct Run {
        dir: tempfile::TempDir,
        path: OsString,
    }

    impl Run {
        fn new() -> Run {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("a run");
            let stand_in = dir.path().join("stand-in");
            std::fs::create_dir(&root).unwrap();
            os::write_program(
                &stand_in,
                format!(
                    "#!/bin/bash\nprintf '<%s>' \"$@\" >> '{}'\n",
                    dir.path().join("started").display()
                ),
            )
            .unwrap();
            put_shim_ahead_of(&stand_in, &root).unwrap();
            let path = path_through_the_shim(&root, &OsString::from("/usr/bin:/bin")).unwrap();
            Run { dir, path }
        }

        fn does<T>(&self, does: fn(&mut Struck<'_>) -> anyhow::Result<T>) -> T {
            does_to_a_run_in(&self.dir.path().join("a run"), "clamp", does).unwrap()
        }

        fn injects(&self, fault: &Fault) {
            let Inject::Do(inject) = fault.inject else {
                panic!("{} raises a flag", fault.name)
            };
            assert_eq!(self.does(inject), Injection::Done);
        }

        fn undoes(&self, fault: &Fault) {
            self.does(fault.undo.unwrap().does);
        }

        fn started(&self) -> String {
            std::fs::read_to_string(self.dir.path().join("started")).unwrap_or_default()
        }

        fn starts(&self) -> Output {
            Command::new("/bin/bash")
                .args(["-c", "exec systemd-run \"$@\"", "bash"])
                .args(ARGS)
                .env("PATH", &self.path)
                .output()
                .unwrap()
        }
    }

    struct Lane {
        process: Child,
        asks: ChildStdin,
        exits: Lines<BufReader<ChildStdout>>,
    }

    impl Lane {
        fn running_in(run: &Run) -> Lane {
            let mut process = Command::new("/bin/bash")
                .args([
                    "-c",
                    "while read -r _; do code=0; systemd-run --version 2>/dev/null || code=$?; echo \"$code\"; done",
                ])
                .env("PATH", &run.path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            Lane {
                asks: process.stdin.take().unwrap(),
                exits: BufReader::new(process.stdout.take().unwrap()).lines(),
                process,
            }
        }

        fn exit_of_a_start(&mut self) -> String {
            writeln!(self.asks).unwrap();
            self.exits.next().unwrap().unwrap()
        }

        fn ends(mut self) {
            drop(self.asks);
            self.process.wait().unwrap();
        }
    }

    #[test]
    fn a_refused_start_exits_non_zero_with_the_service_managers_words_and_starts_nothing() {
        let run = Run::new();
        run.injects(&named(STARTS_REFUSED).unwrap());
        let refused = run.starts();
        assert_eq!(refused.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap().trim_end(),
            REFUSAL
        );
        assert_eq!(run.started(), "");
    }

    #[test]
    fn a_slow_start_goes_through_with_its_arguments_after_the_delay_and_one_with_no_flag_at_once() {
        let run = Run::new();
        let took = |run: &Run| {
            let began = os::call_began();
            assert!(run.starts().status.success());
            began.elapsed()
        };
        let once = "<--version><two words><$HOME *>";
        let at_once = took(&run);
        assert!(at_once < SLOW_START, "took {at_once:?} with no flag");
        assert_eq!(run.started(), once);
        run.injects(&named(STARTS_SLOW).unwrap());
        let slow = took(&run);
        assert!(slow >= SLOW_START, "took only {slow:?}");
        assert_eq!(run.started(), once.repeat(2));
    }

    #[test]
    fn a_process_started_before_the_undo_sees_the_fault_lifted() {
        let run = Run::new();
        let fault = named(STARTS_REFUSED).unwrap();
        let mut lane = Lane::running_in(&run);
        run.injects(&fault);
        assert_eq!(lane.exit_of_a_start(), "1");
        run.undoes(&fault);
        assert_eq!(lane.exit_of_a_start(), "0");
        assert_eq!(
            run.started(),
            "<--version>",
            "the start after the undo must go through the shim: lanes keep the path they started with, so leave the shim on it and remove only the flag"
        );
        lane.ends();
    }

    #[test]
    fn a_slow_start_ends_before_wf_gives_up_on_the_service_manager() {
        assert!(
            SLOW_START * 2 < os::LAUNCH_LIMITS.first_try,
            "wf stops a start after {:?}, and the shim would then never pass it on: shorten SLOW_START",
            os::LAUNCH_LIMITS.first_try
        );
    }
}
