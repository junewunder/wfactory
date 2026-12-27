#![deny(clippy::print_stdout, clippy::print_stderr)]

mod another_looks_first;
#[cfg(false)]
#[path = "../program/main.rs"]
mod compiled_by_the_build_script;
mod counter;
#[cfg(false)]
#[path = "../counter/main.rs"]
mod counter_compiled_by_the_build_script;
mod fake_processes;
mod http_server;
mod made_once;
mod scripted;
mod stand_in;
mod wait;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub use another_looks_first::AnotherLooksFirst;
pub use counter::Counter;
pub use fake_processes::FakeProcesses;
pub use http_server::{HttpRequest, HttpServer};
pub use made_once::MadeOnce;
pub use scripted::{
    Call, NOT_SCRIPTED, OnStart, OnStop, RefusesService, RefusesStart, SavedScript, Scripted,
};
pub use stand_in::{RUNTIME_DIR_ENV, StandIn};
pub use wait::{PATIENCE, until, until_the_digest_of_can_be_kept};

pub const OWNER_ENV: &str = "WF_TEST_OWNER";
pub const SERVICES_ENV: &str = "WF_TEST_SERVICES";
pub const FILES_ENV: &str = "WF_TEST_FILES";
const STATE_DIR_ENV: &str = "WF_STATE_DIR";
const SUBMIT_ENV: &str = "WF_SUBMIT";
const CONFIG_DIR_ENV: &str = "XDG_CONFIG_HOME";
const LAUNCHED_BY_ENV: &str = "CLAUDE_CODE_LAUNCHED_BY_SESSION_IDS";
const SETTINGS_START_WITH: &[u8] = b"WFACTORY_";

const SWEEP: &str = r#"
printf '%s\n' "$WF_TEST_SERVICES" | while IFS= read -r service; do
  [ -n "$service" ] || continue
  timeout 60 systemctl --user stop "$service" >/dev/null 2>&1
  timeout 60 systemctl --user reset-failed "$service" >/dev/null 2>&1
done
printf '%s\n' "$WF_TEST_FILES" | while IFS= read -r file; do
  [ -n "$file" ] && rm -f "$file"
done
true
"#;

const REAPER: &str = r#"
while kill -0 "$WF_TEST_OWNER" 2>/dev/null; do sleep 1; done
"#;

const CP_OF_A_MAC: &str = r#"#!/bin/sh
if [ $# -ne 3 ] || [ "$1" != -- ]; then
  echo "usage: cp -- file path, and not: $*" >&2
  exit 64
fi
exec /bin/cp "$2" "$3"
"#;

pub fn write_cp_of_a_mac(folder: &Path) -> std::io::Result<()> {
    os::write_program(folder.join("cp"), CP_OF_A_MAC)
}

pub fn command_in_world(program: impl AsRef<OsStr>, world: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env(os::ADMISSION_DIR_ENV, world)
        .env_remove(os::OTHER_FACTORIES_ENV)
        .env_remove(LAUNCHED_BY_ENV)
        .env_remove(STATE_DIR_ENV)
        .env_remove(SUBMIT_ENV)
        .env_remove(CONFIG_DIR_ENV);
    for (name, _) in std::env::vars_os() {
        if is_a_factorys_setting(&name) {
            command.env_remove(name);
        }
    }
    command
}

pub fn is_a_factorys_setting(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(SETTINGS_START_WITH)
        || name.as_encoded_bytes().starts_with(b"WF_PERSONAL_")
}

#[derive(Debug)]
pub struct OwnedServices {
    services: Vec<String>,
    files: Vec<PathBuf>,
}

pub fn own_services(services: &[String], files: &[PathBuf]) -> OwnedServices {
    let owned = OwnedServices {
        services: services.to_vec(),
        files: files.to_vec(),
    };
    let mut reaper = owned.command(&format!("{REAPER}{SWEEP}"));
    reaper.env(OWNER_ENV, std::process::id().to_string());
    let mut detached = Command::new("setsid");
    detached
        .arg("-f")
        .arg(reaper.get_program())
        .args(reaper.get_args())
        .envs(
            reaper
                .get_envs()
                .filter_map(|(key, value)| value.map(|value| (key, value))),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Err(error) = detached.status() {
        tracing_free_warning(&format!(
            "could not leave a reaper for {:?}: {error}",
            owned.services
        ));
    }
    owned
}

impl OwnedServices {
    fn command(&self, script: &str) -> Command {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(script)
            .env(SERVICES_ENV, self.services.join("\n"))
            .env(
                FILES_ENV,
                self.files
                    .iter()
                    .map(|file| file.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        command
    }

    pub fn sweep(&self) {
        if let Err(error) = self.command(SWEEP).status() {
            tracing_free_warning(&format!("could not sweep {:?}: {error}", self.services));
        }
    }
}

impl Drop for OwnedServices {
    fn drop(&mut self) {
        self.sweep();
    }
}

#[expect(
    clippy::print_stderr,
    reason = "a test helper with no logger says why it could not clean up"
)]
fn tracing_free_warning(text: &str) {
    eprintln!("test-services: {text}");
}

pub fn terminal_master() -> std::io::Result<std::os::fd::OwnedFd> {
    use rustix::pty::{OpenptFlags, openpt};

    let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY;
    #[cfg(target_os = "linux")]
    let flags = flags | OpenptFlags::CLOEXEC;
    let master = openpt(flags)?;
    #[cfg(not(target_os = "linux"))]
    rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC)?;
    Ok(master)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_in_a_world_of_its_own_does_not_take_a_surrounding_factorys_state_for_its_own() {
        let command = command_in_world("true", Path::new("/a/world"));
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == STATE_DIR_ENV && value.is_none()),
            "Remove {STATE_DIR_ENV} in `command_in_world`: a test run by a trial's gate would read there that it is a trial"
        );
    }

    #[test]
    fn a_hook_in_a_world_of_its_own_does_not_inherit_the_lanes_submit_command() {
        let command = command_in_world("hook.sh", Path::new("/a/world"));
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == SUBMIT_ENV && value.is_none()),
            "Remove {SUBMIT_ENV} in `command_in_world` so the hook starts the test checkout's build instead of the surrounding lane's program"
        );
    }

    #[test]
    fn a_command_in_a_world_of_its_own_does_not_read_the_callers_config_folder() {
        let command = command_in_world("true", Path::new("/a/world"));
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == CONFIG_DIR_ENV && value.is_none()),
            "Remove {CONFIG_DIR_ENV} in `command_in_world`: a test that replaces only HOME would read the guides and machine.toml of whoever runs the gate"
        );
    }

    #[test]
    fn no_setting_of_a_surrounding_factory_reaches_a_command_in_a_world_of_its_own() {
        const PERSONAL: &str = "WF_PERSONAL_MADE_UP";
        const MADE_UP: &str = "WFACTORY_MADE_UP_SETTING";
        const THIS: &str =
            "tests::no_setting_of_a_surrounding_factory_reaches_a_command_in_a_world_of_its_own";
        let said = |mut command: Command| {
            let ran = command.output().unwrap();
            assert!(ran.status.success(), "{ran:?}");
            String::from_utf8(ran.stdout).unwrap()
        };
        if std::env::var_os(MADE_UP).is_some() {
            let reached = said(command_in_world("env", Path::new("/a/world")));
            assert!(
                !reached.contains(MADE_UP) && !reached.contains(PERSONAL),
                "Remove every setting in `command_in_world`: tests run by a factory's own gate would take its settings for theirs"
            );
            return;
        }
        let mut under_a_factory = Command::new(os::executable().unwrap());
        under_a_factory
            .args(["--exact", THIS])
            .env(MADE_UP, "on")
            .env(PERSONAL, "true");
        let ran = said(under_a_factory);
        assert!(ran.contains("1 passed"), "{ran}");
    }
}
