use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::admits::{ADMISSION_DIR_ENV, Admits};
use crate::machine_folder::{own_uid, runtime_dirs};
use crate::memory_limit::own_cgroups;
use crate::program::{FoundProgram, find_program};
use crate::run::{Ran, RunError, call_began, run_in_english};

const SYSTEMCTL: &str = "systemctl";
const ASKS_FOR_THE_VERSION: [&str; 4] = ["--user", "show", "--property", "Version"];
const ANSWERS_WITHIN: Duration = Duration::from_secs(2);
const ASKED_AGAIN_AFTER: Duration = Duration::from_secs(30);
const SOCKETS_OF_A_MANAGER: [&str; 2] = ["systemd/private", "systemd/io.systemd.Manager"];
const COULD_NOT_CONNECT: &str = "Failed to connect";
const AS_NOTHING_IS_THERE: [&str; 4] = [
    "No such file or directory",
    "No medium found",
    "Host is down",
    "not defined",
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Said {
    Answered,
    NothingIsThere(String),
    NoClearAnswer,
}

static LAST_SAID: Mutex<Option<(Instant, Said)>> = Mutex::new(None);

pub fn why_there_is_no_user_manager() -> Option<String> {
    let is_shown = match Admits::asked(std::env::var_os(ADMISSION_DIR_ENV)).given_runtime_dir() {
        Some(given) => holds_a_managers_socket(&[given]),
        None => {
            holds_a_managers_socket(&runtime_dirs())
                || names_the_manager_of(own_uid(), &own_cgroups())
        }
    };
    if is_shown {
        return None;
    }
    let path = std::env::var("PATH").ok();
    if find_program(Path::new(SYSTEMCTL), path.as_deref()) == FoundProgram::Nowhere {
        return Some(format!("{SYSTEMCTL} is not on the PATH"));
    }
    match said_lately() {
        Said::NothingIsThere(why) => Some(why),
        Said::Answered | Said::NoClearAnswer => None,
    }
}

fn holds_a_managers_socket(runtime_dirs: &[PathBuf]) -> bool {
    runtime_dirs.iter().any(|dir| {
        SOCKETS_OF_A_MANAGER
            .iter()
            .any(|socket| match dir.join(socket).symlink_metadata() {
                Ok(_) => true,
                Err(error) => {
                    !matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
                }
            })
    })
}

fn names_the_manager_of(uid: u32, cgroups: &str) -> bool {
    let manager = format!("user@{uid}.service");
    cgroups
        .lines()
        .any(|line| line.split('/').any(|part| part == manager))
}

fn said_lately() -> Said {
    let mut last = LAST_SAID.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, said)) = &*last
        && (*said != Said::NoClearAnswer || at.elapsed() < ASKED_AGAIN_AFTER)
    {
        return said.clone();
    }
    let args = ASKS_FOR_THE_VERSION.map(OsString::from);
    let said = heard(run_in_english(Path::new(SYSTEMCTL), &args, ANSWERS_WITHIN));
    *last = Some((call_began(), said.clone()));
    said
}

fn heard(ran: Result<Ran, RunError>) -> Said {
    match ran {
        Ok(ran) if ran.succeeded() => Said::Answered,
        Ok(ran) => ran
            .stderr
            .lines()
            .find(|line| {
                line.contains(COULD_NOT_CONNECT)
                    && AS_NOTHING_IS_THERE.iter().any(|why| line.contains(why))
            })
            .map_or(Said::NoClearAnswer, |line| {
                Said::NothingIsThere(format!("{SYSTEMCTL} --user said: {}", line.trim()))
            }),
        Err(_) => Said::NoClearAnswer,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::{Said, heard, holds_a_managers_socket, names_the_manager_of};
    use crate::run::{Ran, RunError};

    fn failed_with(stderr: &str) -> Said {
        heard(Ok(Ran {
            code: Some(1),
            stdout: String::new(),
            stderr: stderr.to_owned(),
        }))
    }

    #[test]
    fn only_a_systemctl_that_found_nothing_to_connect_to_says_there_is_no_manager() {
        for said in [
            "Failed to connect to bus: No medium found\n",
            "Failed to connect to bus: No such file or directory\n",
            "System has not been booted with systemd as init system (PID 1). Can't operate.\nFailed to connect to bus: Host is down\n",
            "Failed to connect to user scope bus via local transport: $DBUS_SESSION_BUS_ADDRESS and $XDG_RUNTIME_DIR not defined (consider using --machine=<user>@.host --user to connect to bus of other user)\n",
        ] {
            assert!(
                matches!(failed_with(said), Said::NothingIsThere(_)),
                "{said}"
            );
        }
        for said in [
            "",
            "Failed to connect to bus: Permission denied\n",
            "Failed to connect to bus: Operation not permitted\n",
            "Failed to connect to bus: Connection refused\n",
            "Failed to get properties: Connection timed out\n",
            "Unit made-up.service: No such file or directory\n",
        ] {
            assert_eq!(failed_with(said), Said::NoClearAnswer, "{said}");
        }
        for error in [RunError::NoAnswer, RunError::Failed] {
            assert_eq!(heard(Err(error(String::from("slow")))), Said::NoClearAnswer);
        }
    }

    #[test]
    fn a_manager_shows_by_its_socket_or_by_a_process_that_runs_under_it() {
        let dir = tempfile::tempdir().unwrap();
        let [empty, holds] = ["empty", "holds"].map(|name| dir.path().join(name));
        for runtime in [&empty, &holds] {
            std::fs::create_dir_all(runtime.join("systemd")).unwrap();
        }
        let _socket = UnixListener::bind(holds.join("systemd/private")).unwrap();
        let nowhere = dir.path().join("nowhere");
        assert!(!holds_a_managers_socket(&[nowhere, empty.clone()]));
        assert!(holds_a_managers_socket(&[empty, holds]));

        let under = "0::/user.slice/user-7.slice/user@7.service/wf.slice/wf-1.service\n";
        assert!(names_the_manager_of(7, under));
        assert!(!names_the_manager_of(8, under));
        assert!(!names_the_manager_of(7, "0::/\n"));
    }
}
