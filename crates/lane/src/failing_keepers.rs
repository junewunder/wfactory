use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use os::{JobName, Os, SERVICE_MANAGER, ServiceSeen, ServiceState, Unreachable};
use store::Store;
use tracker::{KEEPER_PREFIX, KeeperTold, KeeperWatch};

use crate::Error;
use crate::old_spelling::shell_word;

pub const KEEPER_RUNS_WELL_AFTER: SignedDuration = SignedDuration::from_mins(10);
pub const KEEPER_RESTARTS_THAT_SHOW_A_FAILURE: u32 = 5;
const LOOKED_AT_EVERY: SignedDuration = SignedDuration::from_mins(1);
const OUTPUT_END_BYTES: u64 = 8 * 1024;
const LINE_SHOWN_CHARS: usize = 300;
const USUAL_STATE_DIR: &str = ".wf";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailingKeeper {
    pub name: JobName,
    pub since: Timestamp,
    given_up: bool,
    restarts: u32,
    dir: PathBuf,
    command: Vec<String>,
    output: Option<PathBuf>,
}

impl FailingKeeper {
    fn seen(service: ServiceSeen, now: Timestamp) -> Option<FailingKeeper> {
        let restarted_often = service.restarts >= KEEPER_RESTARTS_THAT_SHOW_A_FAILURE;
        let runs_well = service
            .started_at
            .is_some_and(|at| now.duration_since(at) >= KEEPER_RUNS_WELL_AFTER);
        let fails = match service.state {
            ServiceState::GivenUp => true,
            ServiceState::WaitsToRestart => restarted_often,
            ServiceState::Runs => restarted_often && !runs_well,
            ServiceState::Down => false,
        };
        if !fails {
            return None;
        }
        let given_up = service.state == ServiceState::GivenUp;
        let since = if given_up {
            service.changed_at
        } else {
            service
                .started_at
                .and_then(|at| at.checked_sub(service.waited_to_restart).ok())
        };
        Some(FailingKeeper {
            name: service.name,
            since: since.unwrap_or(now),
            given_up,
            restarts: service.restarts,
            dir: service.dir,
            command: service.command,
            output: service.output,
        })
    }

    pub fn says(&self) -> String {
        let fails = if self.given_up {
            String::from("failed, and the service manager has given up starting it again")
        } else {
            format!(
                "keeps failing: the service manager has started it again {} times since {} or earlier, and it never ran for {} minutes",
                self.restarts,
                self.since.strftime("%Y-%m-%dT%H:%M:%SZ"),
                KEEPER_RUNS_WELL_AFTER.as_mins()
            )
        };
        format!(
            "The keeper of the factory in {} ({}) {fails}. {}",
            self.dir.display(),
            self.name,
            self.what_to_do()
        )
    }

    pub fn says_with_its_last_output(&self) -> String {
        match self.output.as_deref().and_then(last_line) {
            Some(line) => format!("{} The last line of its output: {line:?}.", self.says()),
            None => self.says(),
        }
    }

    fn what_to_do(&self) -> String {
        if !self.dir.is_dir() {
            return format!(
                "That folder is gone. If the factory is too, `systemctl --user disable --now {}` ends its keeper.",
                self.name
            );
        }
        let dir = shell_word(&self.dir.to_string_lossy());
        let Some(program) = self.program() else {
            return format!(
                "Go there with `cd {dir}` and run the factory's `status` to see its run, then its `up` to start the keeper again."
            );
        };
        format!(
            "Run `cd {dir} && {program} status` to see its run, then `{program} up` there to start the keeper again."
        )
    }

    fn program(&self) -> Option<String> {
        let name = Path::new(self.command.first()?).file_name()?;
        let program = shell_word(&name.to_string_lossy());
        let state_dir = self
            .command
            .iter()
            .skip_while(|word| *word != "--state-dir")
            .nth(1)
            .filter(|state_dir| Path::new(state_dir) != self.dir.join(USUAL_STATE_DIR));
        Some(match state_dir {
            Some(state_dir) => format!("{program} --state-dir {}", shell_word(state_dir)),
            None => program,
        })
    }

    fn told(&self) -> Option<KeeperTold> {
        let number = self.name.as_str().strip_prefix(KEEPER_PREFIX)?;
        Some(KeeperTold {
            number: u32::from_str_radix(number, 16).ok()?,
            since: self.since,
            says: self.says(),
        })
    }
}

fn last_line(output: &Path) -> Option<String> {
    if !std::fs::metadata(output).ok()?.is_file() {
        return None;
    }
    let mut file = std::fs::File::open(output).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(OUTPUT_END_BYTES)))
        .ok()?;
    let mut end = Vec::new();
    file.take(OUTPUT_END_BYTES).read_to_end(&mut end).ok()?;
    let end = String::from_utf8_lossy(&end);
    let line = end.lines().rev().find(|line| !line.trim().is_empty())?;
    Some(line.trim().chars().take(LINE_SHOWN_CHARS).collect())
}

pub fn failing_keepers(os: &dyn Os, now: Timestamp) -> Result<Vec<FailingKeeper>, Unreachable> {
    if os.runner_name() != SERVICE_MANAGER || !os.names_other_factories() {
        return Ok(Vec::new());
    }
    Ok(os
        .services(KEEPER_PREFIX)?
        .into_iter()
        .filter_map(|service| FailingKeeper::seen(service, now))
        .collect())
}

#[derive(Default)]
pub(crate) struct WatchesKeepers<'a> {
    pub(crate) manager: Option<&'a dyn Os>,
    looked_at: Option<Timestamp>,
}

impl WatchesKeepers<'_> {
    pub(crate) fn look(&mut self, store: &mut Store, now: Timestamp) -> Result<(), Error> {
        let Some(manager) = self.manager else {
            return Ok(());
        };
        let lately = |at: Timestamp| at <= now && now.duration_since(at) < LOOKED_AT_EVERY;
        if self.looked_at.is_some_and(lately) {
            return Ok(());
        }
        self.looked_at = Some(now);
        match failing_keepers(manager, now) {
            Ok(failing) => {
                let told: Vec<KeeperTold> =
                    failing.iter().filter_map(FailingKeeper::told).collect();
                KeeperWatch::new(store).see(&told, now)?;
            }
            Err(error) => {
                tracing::warn!(name: "keeper.keepers_unread", why = %error, "keeper.keepers_unread");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::{FailingKeeper, ServiceSeen, ServiceState, Timestamp};

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + second).unwrap()
    }

    fn keeper(dir: &Path, state: ServiceState, restarts: u32) -> ServiceSeen {
        ServiceSeen {
            name: os::JobName::new("wf-keeper-0a1b2c3d").unwrap(),
            state,
            dir: dir.to_owned(),
            command: vec![
                String::from("/run/toy"),
                String::from("--state-dir"),
                dir.join(".wf").to_string_lossy().into_owned(),
                String::from("keep"),
            ],
            output: Some(dir.join("keeper.out")),
            restarts,
            waited_to_restart: Duration::from_secs(1500),
            started_at: Some(at(0)),
            changed_at: Some(at(1)),
        }
    }

    #[test]
    fn a_keeper_fails_when_given_up_or_restarted_often_without_running_ten_minutes_since() {
        use ServiceState::{Down, GivenUp, Runs, WaitsToRestart};
        let dir = tempfile::tempdir().unwrap();
        for (state, restarts, second, since) in [
            (WaitsToRestart, 300, 2, Some(at(-1500))),
            (WaitsToRestart, 5, 290, Some(at(-1500))),
            (Runs, 300, 2, Some(at(-1500))),
            (GivenUp, 0, 90_000, Some(at(1))),
            (WaitsToRestart, 2, 2, None),
            (Runs, 2, 2, None),
            (Runs, 300, 600, None),
            (Down, 300, 2, None),
        ] {
            let seen = FailingKeeper::seen(keeper(dir.path(), state, restarts), at(second));
            assert_eq!(
                seen.map(|failing| failing.since),
                since,
                "{state:?} after {restarts} restarts at {second}"
            );
        }
    }

    #[test]
    fn it_gives_the_command_for_its_folder_and_state_and_the_last_line_that_says_something() {
        let dir = tempfile::tempdir().unwrap();
        let shed = dir.path().join("a shed");
        std::fs::create_dir(&shed).unwrap();
        let long = "x".repeat(20_000);
        std::fs::write(
            shed.join("keeper.out"),
            format!("{long}\ncannot open the state\n\n"),
        )
        .unwrap();
        let mut service = keeper(&shed, ServiceState::GivenUp, 0);
        let said = |service: &ServiceSeen| {
            FailingKeeper::seen(service.clone(), at(2))
                .unwrap()
                .says_with_its_last_output()
        };
        let text = said(&service);
        let cd = format!("`cd '{}' && toy status`", shed.display());
        assert!(text.contains(&cd) && text.contains("`toy up`"), "{text}");
        assert!(
            text.ends_with("The last line of its output: \"cannot open the state\"."),
            "{text}"
        );

        service.command[2] = String::from("/elsewhere");
        service.output = Some(shed.clone());
        let text = said(&service);
        assert!(text.contains("toy --state-dir /elsewhere up"), "{text}");
        assert!(!text.contains("last line"), "{text}");

        service.command = Vec::new();
        assert!(said(&service).contains("the factory's `status`"));

        service.dir = PathBuf::from("/no/such/folder");
        let text = said(&service);
        assert!(text.contains("That folder is gone"), "{text}");
    }
}
