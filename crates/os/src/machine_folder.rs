use std::ffi::OsString;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use crate::Unreachable;

const IN_THE_RUNTIME_DIR: &str = "wf";
const IN_A_MACOS_HOME: &str = "Library/Application Support/wf";
const OWNER_ALONE: u32 = 0o700;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Linux,
    MacOs,
}

impl System {
    pub const HERE: System = if cfg!(target_os = "macos") {
        System::MacOs
    } else {
        System::Linux
    };
}

pub fn machine_folder(
    system: System,
    env: impl Fn(&str) -> Option<OsString>,
) -> Result<PathBuf, Unreachable> {
    match system {
        System::Linux => Ok(linux_runtime_dir(env, own_uid()).join(IN_THE_RUNTIME_DIR)),
        System::MacOs => absolute(&env, "HOME")
            .map(|home| home.join(IN_A_MACOS_HOME))
            .ok_or_else(|| Unreachable {
                runner: crate::A_JOB_RUNNER,
                why: format!(
                    "HOME is not set to an absolute path, and on macOS every session of an account shares ~/{IN_A_MACOS_HOME}: set HOME to the account's home folder"
                ),
            }),
    }
}

pub fn runtime_dir() -> PathBuf {
    linux_runtime_dir(|name| std::env::var_os(name), own_uid())
}

pub(crate) fn create_for_owner_alone(dir: &Path) -> std::io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(OWNER_ALONE)
        .create(dir)
}

pub(crate) fn own_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn absolute(env: impl Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    env(name).map(PathBuf::from).filter(|dir| dir.is_absolute())
}

pub(crate) fn runtime_dirs() -> Vec<PathBuf> {
    absolute(|name| std::env::var_os(name), "XDG_RUNTIME_DIR")
        .into_iter()
        .chain([runtime_dir_of(own_uid())])
        .collect()
}

fn runtime_dir_of(uid: u32) -> PathBuf {
    PathBuf::from(format!("/run/user/{uid}"))
}

fn linux_runtime_dir(env: impl Fn(&str) -> Option<OsString>, uid: u32) -> PathBuf {
    absolute(&env, "XDG_RUNTIME_DIR")
        .or_else(|| Some(runtime_dir_of(uid)).filter(|dir| dir.is_dir()))
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/wf-{uid}")))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::io::{BufRead, BufReader, Read};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::Duration;

    use super::{System, linux_runtime_dir, machine_folder, own_uid};
    use crate::{Admission, NotAdmitted};

    const TAKES_THE_LOCK_IN: &str = "WF_TEST_TAKES_THE_MACOS_LOCK_IN";
    const REPORTS_RUNTIME_DIR: &str = "WF_TEST_REPORTS_RUNTIME_DIR";
    const TAKEN: &str = "the lock was taken";
    const BUSY: &str = "the lock was busy";
    const NOBODY: u32 = u32::MAX - 7;

    fn env<'a>(set: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |asked| {
            set.iter()
                .find(|(name, _)| *name == asked)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn on_macos_the_folder_is_in_the_home_whatever_else_the_environment_says() {
        let home = ("HOME", "/Users/made-up");
        for set in [
            vec![home],
            vec![home, ("TMPDIR", "/var/folders/a/T")],
            vec![home, ("TMPDIR", "/elsewhere")],
            vec![home, ("XDG_RUNTIME_DIR", "/run/made-up")],
        ] {
            assert_eq!(
                machine_folder(System::MacOs, env(&set)).unwrap(),
                Path::new("/Users/made-up/Library/Application Support/wf"),
                "{set:?}"
            );
        }
    }

    #[test]
    fn on_macos_without_a_home_wf_says_so_and_names_no_shared_folder() {
        for set in [
            vec![("TMPDIR", "/tmp"), ("XDG_RUNTIME_DIR", "/run/made-up")],
            vec![("HOME", "")],
            vec![("HOME", "made-up")],
        ] {
            let why = machine_folder(System::MacOs, env(&set)).unwrap_err().why;
            assert!(why.contains("HOME is not set"), "{why}");
        }
    }

    #[test]
    fn on_linux_the_runtime_dir_comes_first_then_the_users_own_then_a_temporary_one() {
        let given = [("XDG_RUNTIME_DIR", "/run/made-up"), ("TMPDIR", "/t")];
        assert_eq!(
            machine_folder(System::Linux, env(&given)).unwrap(),
            Path::new("/run/made-up/wf")
        );
        let owned = PathBuf::from(format!("/run/user/{}", own_uid()));
        if owned.is_dir() {
            assert_eq!(linux_runtime_dir(env(&[]), own_uid()), owned);
        }
        for set in [
            vec![],
            vec![("TMPDIR", "/t")],
            vec![("TMPDIR", "/t"), ("XDG_RUNTIME_DIR", "run")],
        ] {
            assert_eq!(
                linux_runtime_dir(env(&set), NOBODY),
                PathBuf::from(format!("/tmp/wf-{NOBODY}"))
            );
        }
    }

    #[test]
    fn a_process_reporting_the_linux_runtime_dir_without_a_run_user_folder() {
        if let Some(output) = std::env::var_os(REPORTS_RUNTIME_DIR) {
            let dir = linux_runtime_dir(|name| std::env::var_os(name), NOBODY);
            std::fs::write(output, dir.as_os_str().as_encoded_bytes()).unwrap();
        }
    }

    #[test]
    fn on_linux_without_a_runtime_dir_the_lane_and_session_share_the_machine_folder() {
        let session = crate::new_job_tmpdir().unwrap();
        let reported = |tmpdir: Option<&Path>| {
            let output = tempfile::NamedTempFile::new().unwrap();
            let mut process = Command::new(std::env::args_os().next().unwrap());
            process
                .args([
                    "--exact",
                    "machine_folder::tests::a_process_reporting_the_linux_runtime_dir_without_a_run_user_folder",
                ])
                .env(REPORTS_RUNTIME_DIR, output.path())
                .env_remove("XDG_RUNTIME_DIR")
                .env_remove("TMPDIR");
            if let Some(dir) = tmpdir {
                process.env("TMPDIR", dir);
            }
            assert!(process.output().unwrap().status.success());
            std::fs::read_to_string(output.path()).unwrap()
        };
        let lane = reported(None);
        assert_eq!(lane, format!("/tmp/wf-{NOBODY}"));
        assert_eq!(
            reported(Some(session.path())),
            lane,
            "keep the admission lock and supervisor records outside the session's TMPDIR"
        );
    }

    #[test]
    fn a_process_made_only_to_take_the_macos_lock_for_the_test_that_starts_it() {
        if std::env::var_os(TAKES_THE_LOCK_IN).is_none() {
            return;
        }
        let folder = machine_folder(System::MacOs, |name| std::env::var_os(name)).unwrap();
        match Admission::take(&folder.join("admission.lock"), Duration::from_millis(100)) {
            Ok(_held) => {
                println!("{TAKEN}");
                std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
            }
            Err(NotAdmitted::LockBusy { .. }) => println!("{BUSY}"),
            Err(other) => panic!("{other}"),
        }
    }

    #[test]
    fn two_processes_with_different_temporary_folders_exclude_each_other_on_macos() {
        let home = tempfile::tempdir().unwrap();
        let takes_the_lock = |temporary: &str| {
            let temporary = home.path().join(temporary);
            std::fs::create_dir_all(&temporary).unwrap();
            let mut command = Command::new(std::env::args_os().next().unwrap());
            command
                .args([
                    "--exact",
                    "machine_folder::tests::a_process_made_only_to_take_the_macos_lock_for_the_test_that_starts_it",
                    "--nocapture",
                ])
                .env(TAKES_THE_LOCK_IN, "1")
                .env("HOME", home.path())
                .env("TMPDIR", temporary)
                .stdin(Stdio::null());
            command
        };
        let says = |temporary: &str| {
            let ended = takes_the_lock(temporary).output().unwrap();
            String::from_utf8_lossy(&ended.stdout).into_owned()
        };
        let mut first = takes_the_lock("one")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(first.stdout.take().unwrap())
            .lines()
            .map(Result::unwrap);
        let said = lines.find(|line| line.contains(TAKEN) || line.contains(BUSY));
        assert!(said.is_some_and(|line| line.contains(TAKEN)));
        let second = says("two");
        assert!(second.contains(BUSY), "{second}");
        drop(first.stdin.take());
        first.wait().unwrap();
        let third = says("two");
        assert!(third.contains(TAKEN), "{third}");

        let folder = home.path().join("Library/Application Support/wf");
        let mode = std::fs::metadata(folder).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}
