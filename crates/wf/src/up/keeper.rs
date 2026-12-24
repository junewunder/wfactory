use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::SignedDuration;
use lane::{Keeper, Kept};
use os::{Installed, JobName, Os, Service};
use store::Store;
use tracker::Run;

pub const KEEPER_OUTPUT: &str = "keeper.out";
pub const KEEP_EVERY: SignedDuration = SignedDuration::from_secs(2);
pub const SERVICE_DIR_ENV: &str = "WF_SERVICE_DIR";
pub const ENVIRONMENT_ENV: &str = "WF_ENVIRONMENT_SHA256";
pub const KEEPERS_OWN: [&str; 2] = [SERVICE_DIR_ENV, ENVIRONMENT_ENV];

pub fn keeper_name(store: &Store) -> Result<JobName, os::BadName> {
    keeper_of(store.id())
}

fn keeper_of(store: uuid::Uuid) -> Result<JobName, os::BadName> {
    let prefix = jobs::name_prefix(&store.to_string());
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

    use super::{
        KeeperService, KeeperStarted, Kept, keeper_cannot_open, keeper_exit, keeper_name,
        start_keeper,
    };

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
        let mut store =
            store::Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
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
        let store = store::Store::open(&path, uuid::Uuid::from_u128(1)).unwrap();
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
