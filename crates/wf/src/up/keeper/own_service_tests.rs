use std::path::{Path, PathBuf};
use std::sync::Mutex;

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Keeper, Kept, VirtualClock};
use os::{JobName, Os, Unreachable};
use store::Store;
use test_services::{Call, Scripted};
use tracing_subscriber::fmt;
use tracker::{Run, Runs, StopTime, Up};

use super::{KeeperService, LeftBuilds, OwnService, keep, keeper_name, start_keeper};

const BUILD: &[u8] = b"build";

struct Factory {
    dir: tempfile::TempDir,
    clock: VirtualClock,
    os: Scripted,
    keeper: JobName,
}

fn open(path: &Path) -> Store {
    crate::commands::open_a_store_of_a_test(path, uuid::Uuid::from_u128(1))
}

fn open_a_run(path: &Path, until: StopTime, now: Timestamp) -> Run {
    let up = Up {
        lanes: Some(1),
        until,
        ..Up::default()
    };
    Runs::new(&mut open(path)).up(&up, now).unwrap().run
}

impl Factory {
    fn new() -> Factory {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        os.on_start(|_| {
            vec![os::Observed::Ended(os::End {
                how: os::How::Exited { code: 0 },
                ended_at: None,
                memory_peak: None,
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            })]
        });
        let keeper = keeper_name(&open(&dir.path().join("state.db"))).unwrap();
        Factory {
            dir,
            clock: VirtualClock::new(Timestamp::from_second(1_800_000_000).unwrap()),
            os,
            keeper,
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("state.db")
    }

    fn up(&self) {
        let stops = self.clock.now() + SignedDuration::from_mins(1);
        let run = open_a_run(&self.path(), StopTime::At(stops), self.clock.now());
        self.install_for(&run);
    }

    fn install_for(&self, run: &Run) {
        let service = KeeperService {
            factory: "toy",
            exe: "/bin/toy",
            state_dir: self.dir.path(),
            root: self.dir.path(),
            env: Default::default(),
        }
        .service(self.keeper.clone());
        start_keeper(&self.os, &service, run, &os::Build::of(BUILD)).unwrap();
    }

    fn keep(&self) -> Kept {
        self.keep_with(BUILD, || {})
    }

    fn keep_with(&self, installed: &[u8], after_each_look: impl Fn()) -> Kept {
        let (mut store, mut down_store) = (open(&self.path()), open(&self.path()));
        let launch = |member: lane::Member, _: &Run| jobs::Request {
            merge_check: false,
            sandbox: None,
            command: vec![String::from("/bin/toy"), member.to_string()],
            dir: self.dir.path().to_path_buf(),
            env: Default::default(),
            output_dir: self.dir.path().join(lane::JOBS_DIR),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: None,
            tag: None,
        };
        let file_build = |_: &Path| Ok(os::Build::of(installed));
        let mut keeper = Keeper::new(
            &mut store,
            &self.os,
            &self.clock,
            &launch,
            os::Build::of(BUILD),
            &file_build,
        );
        keep(
            &mut keeper,
            &mut down_store,
            None,
            &mut |_| Ok(()),
            |_| {
                after_each_look();
                Ok(true)
            },
            &mut LeftBuilds::new(|| Ok(())),
            OwnService {
                forget_failed_starts: &|| Ok(()),
                disable: &|| self.os.disable_service(&self.keeper),
            },
        )
        .unwrap()
    }

    fn run_is_open(&self) -> bool {
        Runs::new(&mut open(&self.path()))
            .open_run()
            .unwrap()
            .is_some()
    }

    fn starts_at_login(&self) -> bool {
        assert!(self.os.has_installed(&self.keeper), "the unit file stays");
        self.os.has_enabled(&self.keeper)
    }
}

#[test]
fn a_closed_run_leaves_the_keepers_service_disabled_with_its_file_and_the_next_up_enables_it() {
    let factory = Factory::new();
    factory.up();
    assert!(factory.starts_at_login());
    let kept = factory.keep();
    assert!(matches!(kept, Kept::Closed(_)), "{kept:?}");
    assert!(!factory.starts_at_login());
    factory.up();
    assert!(factory.starts_at_login());
}

#[test]
fn a_keeper_left_enabled_that_finds_no_open_run_disables_its_service() {
    let factory = Factory::new();
    factory.up();
    let mut store = open(&factory.path());
    let mut runs = Runs::new(&mut store);
    let run = runs.open_run().unwrap().unwrap();
    assert!(runs.close(&run, || factory.clock.now()).unwrap());
    assert!(factory.starts_at_login());
    assert_eq!(factory.keep(), Kept::NoRun);
    assert!(!factory.starts_at_login());
}

#[test]
fn a_keeper_that_ends_for_another_wf_build_leaves_its_service_enabled() {
    let factory = Factory::new();
    factory.up();
    let kept = factory.keep_with(b"next", || {});
    assert!(
        matches!(kept, Kept::AnotherBuildInstalled { .. }),
        "{kept:?}"
    );
    assert!(factory.starts_at_login());
}

#[test]
fn a_run_opened_after_the_keeper_closed_the_last_one_keeps_the_service_enabled() {
    let factory = Factory::new();
    factory.up();
    let kept = factory.keep_with(BUILD, || {
        if !factory.run_is_open() {
            open_a_run(&factory.path(), StopTime::Keep, factory.clock.now());
        }
    });
    assert!(matches!(kept, Kept::Closed(_)), "{kept:?}");
    assert!(factory.run_is_open());
    assert!(factory.starts_at_login());
}

#[test]
fn a_run_is_closed_and_the_failure_logged_when_the_service_manager_does_not_disable_the_keeper() {
    let factory = Factory::new();
    factory.up();
    factory.os.refuse_service_once_installed(|call| match call {
        Call::DisableService(_) => Some(Unreachable {
            runner: os::SERVICE_MANAGER,
            why: String::from("the bus is gone"),
        }),
        _ => None,
    });
    let log = factory.dir.path().join("log");
    let layer = fmt::layer()
        .with_ansi(false)
        .with_writer(Mutex::new(std::fs::File::create(&log).unwrap()));
    let kept = test_log::captured_by(layer, || factory.keep());
    assert!(matches!(kept, Kept::Closed(_)), "{kept:?}");
    assert!(!factory.run_is_open());
    assert!(factory.starts_at_login());
    let logged = std::fs::read_to_string(log).unwrap();
    assert!(
        logged
            .lines()
            .any(|line| line.contains("keeper.not_disabled") && line.contains("the bus is gone")),
        "{logged}"
    );
}
