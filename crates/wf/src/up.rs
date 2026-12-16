use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use jiff::civil::{DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use lane::{Keeper, Kept};
use os::{Installed, JobName, Lingering, Os, Service};
use serde::Serialize;
use store::Store;
use tracker::Run;

use crate::output::Render;

pub const KEEPER_OUTPUT: &str = "keeper.out";
pub const KEEP_EVERY: SignedDuration = SignedDuration::from_secs(2);
pub const SERVICE_DIR_ENV: &str = "WF_SERVICE_DIR";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Until {
    In(SignedDuration),
    At(Time),
    On(DateTime),
    Exactly(Timestamp),
    Never,
}

pub const NO_STOP_TIME: &str = "none";

pub fn parse_until(text: &str) -> Result<Until, String> {
    if text == NO_STOP_TIME {
        return Ok(Until::Never);
    }
    if let Ok(instant) = Timestamp::from_str(text) {
        return Ok(Until::Exactly(instant));
    }
    if let Ok(on) = DateTime::from_str(text) {
        return Ok(Until::On(on));
    }
    if let Ok(at) = Time::from_str(text) {
        return Ok(Until::At(at));
    }
    match SignedDuration::from_str(text) {
        Ok(after) if after > SignedDuration::ZERO => Ok(Until::In(after)),
        _ => Err(format!(
            "{text:?} is not a stop time: give a time of day such as 07:30, a date and time such as 2026-12-10T07:30, a length such as 8h, or none"
        )),
    }
}

impl Until {
    pub fn stop_time(self, now: Timestamp, zone: &TimeZone) -> Result<tracker::StopTime, String> {
        let wrong = |error: jiff::Error| format!("cannot place the stop time: {error}");
        let at = match self {
            Until::Never => return Ok(tracker::StopTime::Clear),
            Until::Exactly(instant) => Ok(instant),
            Until::In(after) => now.checked_add(after).map_err(wrong),
            Until::On(on) => Ok(on
                .to_zoned_datetime(zone.clone())
                .map_err(wrong)?
                .timestamp()),
            Until::At(at) => {
                let today = now.to_zoned_datetime(zone.clone()).date().to_datetime(at);
                let first = today
                    .to_zoned_datetime(zone.clone())
                    .map_err(wrong)?
                    .timestamp();
                if first > now {
                    return Ok(tracker::StopTime::At(first));
                }
                let tomorrow = today
                    .checked_add(jiff::Span::new().days(1))
                    .map_err(wrong)?;
                Ok(tomorrow
                    .to_zoned_datetime(zone.clone())
                    .map_err(wrong)?
                    .timestamp())
            }
        };
        at.map(tracker::StopTime::At)
    }
}

pub fn only(labels: &[String]) -> Result<tracker::Only, String> {
    match labels {
        [] => Ok(tracker::Only::Keep),
        [every] if every == tracker::EVERY_LABEL => Ok(tracker::Only::Every),
        _ if labels.iter().any(|label| label == tracker::EVERY_LABEL) => Err(format!(
            "--only {} takes units with any labels, so give it alone, not beside --only {}",
            tracker::EVERY_LABEL,
            labels
                .iter()
                .filter(|label| *label != tracker::EVERY_LABEL)
                .cloned()
                .collect::<Vec<_>>()
                .join(" --only ")
        )),
        _ => Ok(tracker::Only::Labels(labels.to_vec())),
    }
}

pub fn parse_grace(text: &str) -> Result<SignedDuration, String> {
    match SignedDuration::from_str(text) {
        Ok(grace) if grace >= SignedDuration::ZERO => Ok(grace),
        _ => Err(format!(
            "{text:?} is not a grace period: give a length such as 20m, or 0s for none"
        )),
    }
}

pub fn warn_about_older_wf() {
    let Some(ran) = os::version_on_path("wf") else {
        return;
    };
    let schema = store::SCHEMA_VERSION;
    let reason = if ran.succeeded() {
        let Some(supported) = ran
            .stdout
            .trim()
            .strip_prefix("wf wfactory ")
            .and_then(|text| text.strip_suffix(')'))
            .and_then(|text| text.rsplit_once(" (store schema "))
            .and_then(|(_, version)| version.parse::<i64>().ok())
        else {
            return;
        };
        if supported >= schema {
            return;
        }
        format!(
            "wf on the PATH understands store schema {supported} and cannot open schema {schema}"
        )
    } else if ran.stderr.contains("unexpected argument '--version'") {
        format!("wf on the PATH does not report its version and may not open store schema {schema}")
    } else {
        return;
    };
    let install = store::install_wf(store::WFACTORY_REV);
    tracing::warn!(name: "up.older_wf", "{reason}. Upgrade wf with\n{install}\n");
}

pub fn keeper_name(store: &Store) -> Result<JobName, os::BadName> {
    let prefix = jobs::name_prefix(&store.id().to_string());
    let tail = prefix
        .strip_prefix("wf-")
        .unwrap_or(&prefix)
        .trim_end_matches('-');
    JobName::new(format!("wf-keeper-{tail}"))
}

pub struct KeeperService<'a> {
    pub factory: &'a str,
    pub exe: &'a str,
    pub state_dir: &'a Path,
    pub root: &'a Path,
    pub env: BTreeMap<String, String>,
}

impl KeeperService<'_> {
    pub fn service(&self, name: JobName) -> Service {
        let mut env = self.env.clone();
        if let Some(dir) = std::env::var_os(SERVICE_DIR_ENV) {
            env.insert(
                SERVICE_DIR_ENV.to_owned(),
                dir.to_string_lossy().into_owned(),
            );
        }
        Service {
            name,
            description: format!(
                "wfactory keeper of {} in {}",
                self.factory,
                self.root.display()
            ),
            command: vec![
                self.exe.to_owned(),
                String::from("--state-dir"),
                self.state_dir.to_string_lossy().into_owned(),
                String::from("keep"),
            ],
            dir: self.root.to_path_buf(),
            env,
            output: self.state_dir.join(KEEPER_OUTPUT),
        }
    }
}

pub fn systemd() -> os::Systemd {
    match std::env::var_os(SERVICE_DIR_ENV) {
        Some(dir) => os::Systemd::new().with_runtime_systemd_unit_dir(PathBuf::from(dir)),
        None => os::Systemd::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeeperStarted {
    pub installed: Installed,
    pub restarted: bool,
}

pub fn start_keeper(
    os: &dyn Os,
    service: &Service,
    run: &Run,
    build: &os::Build,
) -> anyhow::Result<KeeperStarted> {
    let installed = os.install_service(service)?;
    let restarted = installed == Installed::Changed || !run.on_build(build);
    os.start_service(&service.name, restarted)?;
    Ok(KeeperStarted {
        installed,
        restarted,
    })
}

#[derive(Debug, Serialize)]
pub struct UpLine {
    pub run: Run,
    pub new: bool,
    pub keeper: String,
    pub installed: &'static str,
    pub lingering: Option<bool>,
    pub build: os::Build,
    pub moves: bool,
    pub unit_scopes: Vec<String>,
}

impl Render for UpLine {
    fn human(&self) -> String {
        let mut text = format!(
            "{} run {}: {}, kept by {} on wf build {}",
            if self.new { "opened" } else { "changed" },
            self.run.id,
            describe(&self.run, &self.unit_scopes),
            self.keeper,
            self.build
        );
        if self.moves {
            text.push_str(&format!(
                "\nthe keeper starts again on wf build {} and moves the lanes and lander onto it from {}; sessions keep running",
                self.build,
                shown_build(self.run.build.as_ref().map(|run| &run.build))
            ));
        }
        if self.lingering == Some(false) {
            text.push_str("\nwarning: lingering is off for this user, so after a reboot nothing starts until you log in: loginctl enable-linger turns it on");
        }
        text
    }
}

fn shown_build(build: Option<&os::Build>) -> String {
    build.map_or_else(
        || String::from("a wf build from before runs named theirs"),
        |build| format!("wf build {build}"),
    )
}

pub(crate) fn describe(run: &Run, unit_scopes: &[String]) -> String {
    let lanes = match run.lanes {
        1 => String::from("1 lane"),
        n => format!("{n} lanes"),
    };
    let lanes = match kinds_in_words(run) {
        Some(kinds) => format!("{lanes} ({kinds})"),
        None => lanes,
    };
    let until = match run.until {
        Some(until) => format!(
            "until {}",
            until
                .to_zoned_datetime(TimeZone::system())
                .strftime("%Y-%m-%d %H:%M %Z")
        ),
        None => String::from("until down"),
    };
    let only = if run.only.is_empty() {
        String::new()
    } else {
        format!(", only {}", run.only.join(", "))
    };
    let landers = if unit_scopes.is_empty() {
        String::from(" and a lander")
    } else {
        format!(
            ", the shared lander and the lander of each scope with something to land ({})",
            unit_scopes.join(", ")
        )
    };
    format!("{lanes}{landers} {until} (grace {:#}){only}", run.grace)
}

fn kinds_in_words(run: &Run) -> Option<String> {
    if run.kinds.is_empty() {
        return None;
    }
    let mut counted: Vec<(&str, u32)> = Vec::new();
    for seat in 1..=run.lanes {
        let kind = run.kind_of(seat).unwrap_or("the first kind");
        match counted.last_mut() {
            Some((last, count)) if *last == kind => *count += 1,
            _ => counted.push((kind, 1)),
        }
    }
    Some(
        counted
            .iter()
            .map(|(kind, count)| format!("{count} {kind}"))
            .collect::<Vec<_>>()
            .join(", "),
    )
}

pub fn installed_name(installed: Installed) -> &'static str {
    match installed {
        Installed::New => "new",
        Installed::Unchanged => "unchanged",
        Installed::Changed => "changed",
    }
}

pub fn lingering(os: &dyn Os) -> Option<bool> {
    match os.lingering() {
        Lingering::On => Some(true),
        Lingering::Off => Some(false),
        Lingering::Unknown { why } => {
            tracing::warn!(name: "up.lingering_unknown", why, "up.lingering_unknown");
            None
        }
    }
}

#[derive(Debug, Serialize)]
pub struct DownLine {
    pub run: Run,
    pub now: bool,
}

impl Render for DownLine {
    fn human(&self) -> String {
        if self.now {
            format!(
                "run {}: stopping now; sessions still running are stopped without counting their attempt",
                self.run.id
            )
        } else {
            format!(
                "run {}: lanes stop claiming; sessions still running get {:#} to finish",
                self.run.id, self.run.grace
            )
        }
    }
}

pub fn keeper_exit(kept: &Kept) -> u8 {
    match kept {
        Kept::Closed(_) | Kept::AnotherBuildInstalled { .. } => os::LOOK_AGAIN_EXIT,
        Kept::NoRun | Kept::Keeping(_) => 0,
    }
}

pub fn keep(
    keeper: &mut Keeper<'_>,
    store: &mut Store,
    on_down: &mut dyn FnMut(&mut Store) -> Result<(), String>,
    mut tidy: impl FnMut(&Store) -> anyhow::Result<bool>,
) -> anyhow::Result<Kept> {
    let mut more = true;
    loop {
        let kept = keeper.keep(&mut || on_down(store));
        if more && kept.is_ok() {
            more = tidy(store).unwrap_or_else(|error| {
                tracing::warn!(name: "keeper.tidy_failed", why = %error, "keeper.tidy_failed");
                false
            });
        }
        match kept {
            Ok(Kept::Keeping(_)) => {}
            Ok(ended) => return Ok(ended),
            Err(error) => {
                tracing::warn!(name: "keeper.failed", why = %error, "keeper.failed");
            }
        }
        keeper.clock().sleep(KEEP_EVERY);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use os::{Call, Installed, Scripted};
    use tracker::{RunId, Runs, Up};

    use super::{KeeperService, KeeperStarted, Kept, keeper_exit, keeper_name, start_keeper};

    fn restarts(os: &Scripted) -> Vec<bool> {
        os.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::StartService { restart, .. } => Some(restart),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn up_from_another_build_than_the_runs_restarts_the_keeper_and_from_the_runs_build_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            store::Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let at = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        let (first, next) = (os::Build::of(b"first"), os::Build::of(b"next"));
        let run = Runs::new(&mut store)
            .up(
                &Up {
                    lanes: Some(1),
                    ..Up::default()
                },
                at,
            )
            .unwrap()
            .run;
        let os = Scripted::new();
        let service = KeeperService {
            factory: "toy",
            exe: "/bin/toy",
            state_dir: Path::new("/state"),
            root: Path::new("/repo"),
            env: Default::default(),
        }
        .service(keeper_name(&store).unwrap());
        assert_eq!(
            start_keeper(&os, &service, &run, &first).unwrap(),
            KeeperStarted {
                installed: Installed::New,
                restarted: true
            },
            "a run no keeper has named a wf build for is moved by the keeper up starts"
        );
        let run = Runs::new(&mut store)
            .move_to_build(&run, &first, || at)
            .unwrap();
        assert_eq!(
            start_keeper(&os, &service, &run, &first).unwrap(),
            KeeperStarted {
                installed: Installed::Unchanged,
                restarted: false
            },
            "up from the run's wf build restarts nothing"
        );
        assert_eq!(
            start_keeper(&os, &service, &run, &next).unwrap(),
            KeeperStarted {
                installed: Installed::Unchanged,
                restarted: true
            },
            "up from another wf build restarts the keeper though its unit is unchanged"
        );
        assert_eq!(restarts(&os), [true, false, true]);
    }

    #[test]
    fn a_keeper_that_finds_another_build_installed_ends_with_75_so_its_unit_starts_it_again() {
        let installed = Kept::AnotherBuildInstalled {
            run: RunId(1),
            file: std::path::PathBuf::from("/bin/toy"),
            installed: os::Build::of(b"next"),
        };
        assert_eq!(keeper_exit(&installed), os::LOOK_AGAIN_EXIT);
        assert_eq!(keeper_exit(&Kept::Closed(RunId(1))), os::LOOK_AGAIN_EXIT);
        assert_eq!(keeper_exit(&Kept::NoRun), 0);
    }
}
