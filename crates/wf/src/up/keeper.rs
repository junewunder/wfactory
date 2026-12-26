use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::SignedDuration;
use lane::{Keeper, Kept};
use os::{InstallError, Installed, JobName, Lingering, Os, ReadLimits, Service, Unreachable};
use store::Store;
use tracker::Run;

use super::courier::Courier;
use crate::stack_lander::LeftBuilds;

pub const KEEPER_OUTPUT: &str = "keeper.out";
pub const KEEP_EVERY: SignedDuration = SignedDuration::from_secs(2);
pub const RUNS_WELL_AFTER: SignedDuration = lane::KEEPER_RUNS_WELL_AFTER;
pub const SERVICE_DIR_ENV: &str = "WF_SERVICE_DIR";
pub const ENVIRONMENT_ENV: &str = "WF_ENVIRONMENT_SHA256";
pub const KEEPERS_OWN: [&str; 2] = [SERVICE_DIR_ENV, ENVIRONMENT_ENV];

pub fn keeper_name(store: &Store) -> Result<JobName, os::BadName> {
    keeper_of(store.id())
}

pub fn keeper_of(store: uuid::Uuid) -> Result<JobName, os::BadName> {
    service_of(store, "keeper")
}

pub fn planned_command_name(store: &Store, id: i64) -> Result<JobName, os::BadName> {
    planned_command_of(store.id(), id)
}

pub fn planned_command_of(store: uuid::Uuid, id: i64) -> Result<JobName, os::BadName> {
    let of_the_store = service_of(store, "at")?;
    JobName::new(format!("{of_the_store}-{id}"))
}

fn service_of(store: uuid::Uuid, what: &str) -> Result<JobName, os::BadName> {
    let prefix = jobs::name_prefix(&store.to_string());
    let tail = prefix
        .strip_prefix("wf-")
        .unwrap_or(&prefix)
        .trim_end_matches('-');
    JobName::new(format!("wf-{what}-{tail}"))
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
        env.insert(ENVIRONMENT_ENV.to_owned(), environment_sha256(&self.env));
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

pub fn open_runs_keeper(state_dir: &Path) -> anyhow::Result<Option<JobName>> {
    let live = state_dir.join(crate::commands::DATABASE_FILE);
    if !live.exists() {
        return Ok(None);
    }
    let store = Store::id_while_a_run_is_open(&live).with_context(|| {
        format!(
            "up changed nothing: it could not read from {} whether a run is open",
            live.display()
        )
    })?;
    Ok(store.map(keeper_of).transpose()?)
}

pub fn systemd() -> os::Systemd {
    match std::env::var_os(SERVICE_DIR_ENV) {
        Some(dir) => os::Systemd::new().with_runtime_systemd_unit_dir(PathBuf::from(dir)),
        None => os::Systemd::new(),
    }
}

pub struct KeepersService {
    manager: Box<dyn Os>,
}

impl KeepersService {
    pub fn read_within(limits: ReadLimits) -> KeepersService {
        KeepersService {
            manager: Box::new(systemd().with_read_limits(limits)),
        }
    }

    #[cfg(test)]
    pub fn run_by(manager: impl Os + 'static) -> KeepersService {
        KeepersService {
            manager: Box::new(manager),
        }
    }

    pub fn manager_name(&self) -> &'static str {
        self.manager.runner_name()
    }

    pub fn env(&self, keeper: &JobName) -> Result<Option<BTreeMap<String, String>>, InstallError> {
        self.manager.service_env(keeper)
    }

    pub fn services(&self, prefix: &str) -> Result<Vec<os::ServiceSeen>, Unreachable> {
        self.manager.services(prefix)
    }

    pub fn environment(&self) -> Result<BTreeMap<String, String>, Unreachable> {
        self.manager.environment()
    }

    pub fn lingering(&self) -> Lingering {
        self.manager.lingering()
    }
}

pub fn environment_sha256(env: &BTreeMap<String, String>) -> String {
    let mut passed = env.clone();
    passed.retain(|name, _| !KEEPERS_OWN.contains(&name.as_str()));
    jobs::env_sha256(&passed)
}

pub fn environment_the_keeper_started_with(
    in_its_process: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    in_its_process(ENVIRONMENT_ENV)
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
    let restarted = installed == Installed::Changed
        || !run.on_build(build)
        || !run.passes_on(&environment_sha256(&service.env));
    os.start_service(&service.name, restarted)?;
    Ok(KeeperStarted {
        installed,
        restarted,
    })
}

pub const LANES_MOVE_WITHIN: SignedDuration = SignedDuration::from_mins(1);
const LOOKS_AT_THE_LANES_EVERY: SignedDuration = SignedDuration::from_secs(1);

pub fn wait_for_the_lanes_to_move(
    store: &mut Store,
    os: &dyn Os,
    opened: &Run,
    (build, environment_sha256): (&os::Build, &str),
    clock: &dyn lane::Clock,
) -> anyhow::Result<()> {
    let watch = lane::Stopwatch::start(clock);
    loop {
        let run = tracker::Runs::new(store).get(opened.id)?;
        let moved = run.on_build(build)
            && run.passes_on(environment_sha256)
            && lane::lanes_left_from_before_the_move(store, os, &run)? == 0;
        if moved || run.ended_at.is_some() {
            return Ok(());
        }
        if watch.elapsed(clock) >= LANES_MOVE_WITHIN {
            anyhow::bail!(
                "the keeper did not start every lane again on wf build {build} with the environment up gave it within {LANES_MOVE_WITHIN:#}"
            );
        }
        clock.sleep(LOOKS_AT_THE_LANES_EVERY);
    }
}

pub fn keeper_exit(kept: &Kept) -> u8 {
    match kept {
        Kept::Closed(_) | Kept::AnotherBuildInstalled { .. } => os::LOOK_AGAIN_EXIT,
        Kept::NoRun | Kept::Keeping(_) => 0,
    }
}

pub fn keeper_cannot_open(error: anyhow::Error) -> anyhow::Result<u8> {
    match error.downcast_ref::<store::Error>() {
        Some(store::Error::SchemaTooNew {
            found, supported, ..
        }) => {
            tracing::error!(
                name: "keeper.outgrown",
                found,
                supported,
                exit = os::WAIT_FOR_OWNER_EXIT,
                "keeper.outgrown: the state database is at schema version {found}, newer than this wf build understands ({supported}), so this keeper ends and is not started again; up from the newer wf build moves the run onto it"
            );
            Ok(os::WAIT_FOR_OWNER_EXIT)
        }
        _ => Err(error),
    }
}

type AsksTheManager<'a> = &'a dyn Fn() -> Result<(), Unreachable>;

#[derive(Clone, Copy)]
pub struct OwnService<'a> {
    pub forget_failed_starts: AsksTheManager<'a>,
    pub disable: AsksTheManager<'a>,
}

impl OwnService<'_> {
    fn starts_at_no_login_without_a_run(self, store: &mut Store) {
        match self.disable_unless_a_run_is_open(store) {
            Ok(true) => tracing::info!(name: "keeper.disabled", "keeper.disabled"),
            Ok(false) => {
                tracing::info!(name: "keeper.left_enabled", "keeper.left_enabled: a run was opened since the keeper looked");
            }
            Err(error) => {
                tracing::warn!(name: "keeper.not_disabled", why = %format!("{error:#}"), "keeper.not_disabled: no run is open, but this keeper's service still starts at every login; the next keeper that finds no open run tries again");
            }
        }
    }

    fn disable_unless_a_run_is_open(self, store: &mut Store) -> anyhow::Result<bool> {
        let keeps_up_from_opening_a_run = store.change()?;
        if tracker::open_run_in(keeps_up_from_opening_a_run.sql())?.is_some() {
            return Ok(false);
        }
        (self.disable)()?;
        Ok(true)
    }
}

pub fn keep(
    keeper: &mut Keeper<'_>,
    store: &mut Store,
    mut courier: Option<&mut Courier<'_>>,
    on_down: &mut dyn FnMut(&mut Store) -> Result<(), String>,
    mut tidy: impl FnMut(&Store) -> anyhow::Result<bool>,
    left_builds: &mut LeftBuilds,
    service: OwnService<'_>,
) -> anyhow::Result<Kept> {
    let forgets = || {
        (service.forget_failed_starts)()
            .inspect_err(|error| {
                tracing::warn!(name: "keeper.failed_starts_still_counted", why = %error, "keeper.failed_starts_still_counted: the service manager still counts this keeper's earlier failed starts, so it may wait minutes before it starts the keeper again");
            })
            .is_ok()
    };
    let mut until_it_runs_well = Some(lane::Stopwatch::start(keeper.clock()));
    let mut more = true;
    let mut last_ones_carried = false;
    loop {
        if let Some(courier) = &mut courier {
            courier.carry();
        }
        let kept = keeper.keep(&mut || on_down(store));
        if more && kept.is_ok() {
            more = tidy(store).unwrap_or_else(|error| {
                tracing::warn!(name: "keeper.tidy_failed", why = %error, "keeper.tidy_failed");
                false
            });
        }
        match kept {
            Ok(keeping @ Kept::Keeping(_)) => {
                last_ones_carried = false;
                left_builds.look(store, &keeping);
            }
            Ok(ended) => {
                if let Some(courier) = &mut courier {
                    match ended {
                        Kept::AnotherBuildInstalled { .. } => courier.hear_the_one_on_its_way(),
                        _ if last_ones_carried => {}
                        _ => courier.carry_the_last_ones(),
                    }
                    if ended == Kept::NoRun && !last_ones_carried {
                        last_ones_carried = true;
                        continue;
                    }
                }
                left_builds.look(store, &ended);
                if matches!(ended, Kept::Closed(_) | Kept::NoRun) {
                    service.starts_at_no_login_without_a_run(store);
                }
                if keeper_exit(&ended) == os::LOOK_AGAIN_EXIT {
                    forgets();
                }
                return Ok(ended);
            }
            Err(error) => {
                tracing::warn!(name: "keeper.failed", why = %error, "keeper.failed");
            }
        }
        let clock = keeper.clock();
        if until_it_runs_well.is_some_and(|watch| watch.elapsed(clock) >= RUNS_WELL_AFTER) {
            until_it_runs_well = (!forgets()).then(|| lane::Stopwatch::start(clock));
        }
        clock.sleep(KEEP_EVERY);
    }
}

#[cfg(test)]
mod own_service_tests;

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use jiff::{SignedDuration, Timestamp};
    use lane::{Clock, Keeper, VirtualClock};
    use os::Installed;
    use test_services::{Call, Scripted};
    use tracker::{RunId, Runs, Up};

    use super::{
        KeeperService, KeeperStarted, Kept, LeftBuilds, OwnService, keep, keeper_cannot_open,
        keeper_exit, keeper_name, start_keeper,
    };

    const BETWEEN_LOOKS: SignedDuration = SignedDuration::from_secs(30);
    const LONG_ENOUGH_TO_ASK_THREE_TIMES: SignedDuration = SignedDuration::from_mins(31);

    fn one_lane() -> Up {
        Up {
            lanes: Some(1),
            ..Up::default()
        }
    }

    fn forgets_failed_starts_at(
        installed: &os::Build,
        answers: impl Fn(SignedDuration) -> Result<(), os::Unreachable>,
    ) -> (Kept, Vec<SignedDuration>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let open =
            |path: &Path| crate::commands::open_a_store_of_a_test(path, uuid::Uuid::from_u128(1));
        let (mut store, mut down_store) = (open(&path), open(&path));
        let began = Timestamp::from_second(1_800_000_000).unwrap();
        let clock = Arc::new(VirtualClock::new(began));
        Runs::new(&mut store).up(&one_lane(), began).unwrap();
        let passes = Arc::downgrade(&clock);
        clock.on_sleep(move |now| {
            if let Some(clock) = passes.upgrade() {
                clock.advance(BETWEEN_LOOKS.saturating_sub(super::KEEP_EVERY));
            }
            if now.duration_since(began) >= LONG_ENOUGH_TO_ASK_THREE_TIMES {
                let mut store =
                    crate::commands::open_a_store_of_a_test(&path, uuid::Uuid::from_u128(1));
                let mut runs = Runs::new(&mut store);
                if let Some(run) = runs.open_run().unwrap() {
                    assert!(runs.close(&run, || now).unwrap());
                }
            }
        });
        let os = Scripted::new();
        let output_dir = dir.path().join("jobs");
        let launch = |member: lane::Member, _: &tracker::Run| jobs::Request {
            merge_check: false,
            sandbox: None,
            command: vec![String::from("/bin/toy"), member.to_string()],
            dir: dir.path().to_path_buf(),
            env: Default::default(),
            output_dir: output_dir.clone(),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: None,
            tag: None,
        };
        let file_build = |_: &Path| Ok(installed.clone());
        let mut keeper = Keeper::new(
            &mut store,
            &os,
            &clock,
            &launch,
            os::Build::of(b"first"),
            &file_build,
        );
        let asked = RefCell::new(Vec::new());
        let gave_back = Arc::new(AtomicUsize::new(0));
        let mut left_builds = LeftBuilds::new({
            let gave_back = gave_back.clone();
            move || {
                gave_back.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
        });
        let kept = keep(
            &mut keeper,
            &mut down_store,
            None,
            &mut |_| Ok(()),
            |_| Ok(false),
            &mut left_builds,
            OwnService {
                forget_failed_starts: &|| {
                    let ran_for = clock.now().duration_since(began);
                    asked.borrow_mut().push(ran_for);
                    answers(ran_for)
                },
                disable: &|| Ok(()),
            },
        )
        .unwrap();
        left_builds.waits();
        assert_eq!(
            gave_back.load(Ordering::Relaxed),
            usize::from(kept == Kept::NoRun),
            "a keeper of a run without a stack lander gives back once what one left"
        );
        (kept, asked.into_inner())
    }

    #[test]
    fn a_keeper_has_its_failed_starts_forgotten_once_it_ran_for_ten_minutes_so_a_kill_after_an_hour_waits_five_seconds()
     {
        let (kept, asked) = forgets_failed_starts_at(&os::Build::of(b"first"), |_| Ok(()));
        assert_eq!(kept, Kept::NoRun);
        assert_eq!(asked, [SignedDuration::from_mins(10)]);
    }

    #[test]
    fn a_keeper_whose_service_manager_does_not_forget_its_failed_starts_asks_again_ten_minutes_later()
     {
        let (_, asked) = forgets_failed_starts_at(&os::Build::of(b"first"), |ran_for| {
            if ran_for < SignedDuration::from_mins(20) {
                return Err(os::Unreachable {
                    runner: os::SERVICE_MANAGER,
                    why: String::from("no answer"),
                });
            }
            Ok(())
        });
        assert_eq!(asked, [10, 20].map(SignedDuration::from_mins));
    }

    #[test]
    fn a_keeper_that_ends_for_another_build_has_its_failed_starts_forgotten_first_so_it_is_back_at_once()
     {
        let next = os::Build::of(b"next");
        let (kept, asked) = forgets_failed_starts_at(&next, |_| Ok(()));
        assert!(
            matches!(kept, Kept::AnotherBuildInstalled { .. }),
            "{kept:?}"
        );
        assert_eq!(asked, [SignedDuration::ZERO]);
    }

    #[test]
    fn up_gives_a_unit_installed_with_one_fixed_wait_the_growing_one_and_restarts_its_keeper() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let at = Timestamp::from_second(1_800_000_000).unwrap();
        let build = os::Build::of(b"first");
        let mut runs = Runs::new(&mut store);
        let run = runs.up(&one_lane(), at).unwrap().run;
        let run = runs.move_to_build(&run, &build, || at).unwrap();
        let service = KeeperService {
            factory: "toy",
            exe: "/bin/toy",
            state_dir: Path::new("/state"),
            root: Path::new("/repo"),
            env: Default::default(),
        }
        .service(keeper_name(&store).unwrap());
        let text = os::systemd_unit_text(&service);
        let with_a_fixed_wait: String = text
            .lines()
            .filter(|line| {
                !line.starts_with("RestartSteps=") && !line.starts_with("RestartMaxDelaySec=")
            })
            .map(|line| format!("{line}\n"))
            .collect();
        assert_ne!(with_a_fixed_wait, text);
        let installed = dir.path().join(service.name.systemd_unit());
        std::fs::write(&installed, with_a_fixed_wait).unwrap();
        let (systemctl, calls) = (dir.path().join("systemctl"), dir.path().join("calls"));
        os::write_program(
            &systemctl,
            format!("#!/bin/sh\necho \"$*\" >> '{}'\n", calls.display()),
        )
        .unwrap();
        let systemd = os::Systemd::new()
            .with_systemctl(&systemctl)
            .with_runtime_systemd_unit_dir(dir.path());
        assert_eq!(
            start_keeper(&systemd, &service, &run, &build).unwrap(),
            KeeperStarted {
                installed: Installed::Changed,
                restarted: true
            }
        );
        assert_eq!(std::fs::read_to_string(&installed).unwrap(), text);
        let calls = std::fs::read_to_string(&calls).unwrap();
        let place = |verb: &str| calls.lines().position(|call| call.contains(verb));
        assert!(place("daemon-reload").is_some(), "{calls}");
        assert!(place("daemon-reload") < place("restart"), "{calls}");
    }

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
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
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
        assert!(
            start_keeper(&os, &service, &run, &first).unwrap().restarted,
            "a run no keeper has named an environment for has not taken the one up gives"
        );
        let environment = super::environment_sha256(&service.env);
        let run = Runs::new(&mut store)
            .pass_on(&run, &environment, || at)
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
        assert_eq!(restarts(&os), [true, true, false, true]);
    }

    struct At(std::cell::Cell<jiff::Timestamp>);

    impl lane::Clock for At {
        fn now(&self) -> jiff::Timestamp {
            self.0.get()
        }

        fn awake(&self) -> jiff::SignedDuration {
            self.0.get().duration_since(jiff::Timestamp::UNIX_EPOCH)
        }

        fn sleep(&self, duration: jiff::SignedDuration) {
            self.0.set(self.0.get() + duration);
        }
    }

    #[test]
    fn a_keeper_started_before_systemd_read_the_new_file_records_what_it_passes_on_and_the_next_one_starts_the_lanes_again()
     {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let clock = At(std::cell::Cell::new(
            jiff::Timestamp::from_second(1_800_000_000).unwrap(),
        ));
        let build = os::Build::of(b"build");
        let lanes = Up {
            lanes: Some(1),
            ..Up::default()
        };
        let run = Runs::new(&mut store)
            .up(&lanes, clock.0.get())
            .unwrap()
            .run
            .id;
        let name = keeper_name(&store).unwrap();
        let service = |value: &str| {
            KeeperService {
                factory: "toy",
                exe: "/bin/toy",
                state_dir: dir.path(),
                root: dir.path(),
                env: [(String::from("TOY_MODEL"), value.to_owned())].into(),
            }
            .service(name.clone())
        };
        let (old, new) = (service("old"), service("new"));
        let os = Scripted::new();
        os.on_start(|_| {
            vec![os::Observed::Running {
                pid: 7,
                memory_in_use: None,
            }]
        });
        let keeper_starts_with = |store: &mut store::Store, loaded: &os::Service| {
            lane::Clock::sleep(&clock, jiff::SignedDuration::from_mins(1));
            let launch = |member: lane::Member, _: &tracker::Run| jobs::Request {
                merge_check: false,
                sandbox: None,
                command: vec![member.to_string()],
                dir: dir.path().to_path_buf(),
                env: loaded.env.clone(),
                output_dir: dir.path().join(lane::JOBS_DIR),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
                time_limit: None,
                tag: None,
            };
            let file_build = |_: &Path| Ok(build.clone());
            lane::Keeper::new(store, &os, &clock, &launch, build.clone(), &file_build)
                .passing_on(super::environment_the_keeper_started_with(|name| {
                    loaded.env.get(name).cloned()
                }))
                .keep(&mut || Ok(()))
                .unwrap();
            Runs::new(store).get(run).unwrap()
        };
        let passes_on = |run: &tracker::Run, service: &os::Service| {
            run.passes_on(&super::environment_sha256(&service.env))
        };
        os::Os::install_service(&os, &old).unwrap();
        assert!(passes_on(&keeper_starts_with(&mut store, &old), &old));

        os::Os::install_service(&os, &new).unwrap();
        let run = keeper_starts_with(&mut store, &old);
        assert!(
            passes_on(&run, &old) && !passes_on(&run, &new),
            "the file says what the next keeper starts with, not what this one passes on"
        );
        assert!(os.stops().is_empty());
        assert_eq!(
            start_keeper(&os, &new, &run, &build).unwrap(),
            KeeperStarted {
                installed: Installed::Unchanged,
                restarted: true
            }
        );
        let started = os.starts().len();
        assert!(passes_on(&keeper_starts_with(&mut store, &new), &new));
        assert_eq!(
            os.stops().len(),
            started,
            "every member started with the old environment is stopped"
        );
    }

    #[test]
    fn a_keeper_that_cannot_open_a_store_a_newer_wf_build_migrated_ends_with_a_status_its_unit_does_not_restart()
     {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let store = crate::commands::open_a_store_of_a_test(&path, uuid::Uuid::from_u128(1));
        store
            .sql()
            .unwrap()
            .pragma_update(None, "user_version", store::SCHEMA_VERSION + 1)
            .unwrap();
        drop(store);
        let Err(too_new) = store::Store::open(&path, uuid::Uuid::from_u128(1)) else {
            panic!("a store at a newer schema opened");
        };
        assert_eq!(
            keeper_cannot_open(too_new.into()).unwrap(),
            os::WAIT_FOR_OWNER_EXIT
        );
        let unit = os::systemd_unit_text(&os::Service {
            name: os::JobName::new("wf-keeper-1").unwrap(),
            description: String::from("keeper"),
            command: vec![String::from("/bin/toy")],
            dir: std::path::PathBuf::from("/repo"),
            env: Default::default(),
            output: std::path::PathBuf::from("/out"),
        });
        assert!(
            unit.contains(&format!(
                "RestartPreventExitStatus={}\n",
                os::WAIT_FOR_OWNER_EXIT
            )),
            "{unit}"
        );
        assert!(
            keeper_cannot_open(anyhow::anyhow!("the disk is gone")).is_err(),
            "any other failure is the keeper's ordinary failure, restarted after a pause"
        );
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
