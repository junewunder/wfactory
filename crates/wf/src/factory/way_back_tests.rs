use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use clap::Parser;
use jiff::Timestamp;
use os::{Build, End, How, JobName, Observed, Unreachable};
use rusqlite::{Connection, TransactionBehavior};
use test_services::{Call, Scripted};
use tracker::{Runs, Tracker};

use super::Factory;
use super::up::tests::Sleeps;
use crate::cli::{FactoryCli, FactoryCommand};
use crate::commands::open_store;
use crate::output::Render;
use crate::up::Upped;
use crate::way_back::{WayBack, newest};

const OLDER: &str = "run_stack_lander";
const LANE: &str = "wf-toy-lane-1";
const STACK_LANDER: &str = "wf-toy-stack-lander";
const RUNNING: Observed = Observed::Running {
    pid: 7,
    memory_in_use: None,
};

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn killed() -> Observed {
    Observed::Ended(End {
        how: How::Signaled { signal: 15 },
        ended_at: None,
        memory_peak: None,
        cpu_ns: None,
        timed_out: false,
        asleep: None,
    })
}

struct World {
    dir: tempfile::TempDir,
    os: Arc<Scripted>,
}

struct Writer {
    goes_on: Arc<AtomicBool>,
    recorded: Arc<AtomicI64>,
    thread: std::thread::JoinHandle<()>,
}

impl Writer {
    fn ends(self) -> i64 {
        self.goes_on.store(false, Ordering::SeqCst);
        self.thread.join().unwrap();
        self.recorded.load(Ordering::SeqCst)
    }
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            os: Arc::new(Scripted::new().with_the_real_running_image()),
        };
        std::fs::create_dir_all(world.state()).unwrap();
        let mut store = open_store(&world.state(), now()).unwrap();
        Tracker::new(&mut store)
            .add("say hello", "", "unit", now())
            .unwrap();
        world
    }

    fn on_build(words: &str) -> World {
        let world = World::new();
        world.runs_on(words);
        world
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn live(&self) -> PathBuf {
        self.state().join(crate::commands::DATABASE_FILE)
    }

    fn runs_on(&self, words: &str) {
        let build = Build::of(words.as_bytes());
        let mut store = open_store(&self.state(), now()).unwrap();
        let mut runs = Runs::new(&mut store);
        let up = tracker::Up {
            lanes: Some(1),
            ..tracker::Up::default()
        };
        let run = runs.up(&up, now()).unwrap().run;
        runs.move_to_build(&run, &build, now).unwrap();
        let folder = self.state().join("run").join(build.hex());
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("toy"), words).unwrap();
    }

    fn is_at_an_older_schema(&self) -> i64 {
        store::rewrite_as_of(&self.live(), OLDER).unwrap();
        let live = Connection::open(self.live()).unwrap();
        let older = schema_of(&live);
        live.execute("UPDATE run SET build_schema = ?1", [older])
            .unwrap();
        older
    }

    fn has_a_member(&self, name: &str, seat: u32) {
        let store = open_store(&self.state(), now()).unwrap();
        store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO job (name, tag, state, spec, launched_at) VALUES (?1, ?2, 'running', '{}', 0)",
                [name, &format!("run1.m{seat}.n1")],
            )
            .unwrap();
        self.os.set(&JobName::new(name).unwrap(), RUNNING);
    }

    fn keeper(&self) -> JobName {
        crate::up::keeper_name(&open_store(&self.state(), now()).unwrap()).unwrap()
    }

    fn up(&self, words: &[&str]) -> Result<String, String> {
        let cli = FactoryCli::try_parse_from(["toy", "up"].iter().chain(words)).unwrap();
        let FactoryCommand::Up(args) = cli.command else {
            panic!("up parses as up");
        };
        let upped = Factory::new("toy").env("PATH", "/no-worker-here").up_on(
            &*self.os,
            (self.dir.path(), Path::new("/bin/toy")),
            &args,
            &tracker::Acting::default(),
            &self.state(),
            &Sleeps {
                now: std::cell::Cell::new(now()),
                on_sleep: &|_| {},
            },
        );
        match upped {
            Ok(Upped::Opened(line)) => Ok(line.human()),
            Ok(_) => panic!("up opens or changes a run"),
            Err(error) => Err(format!("{error:#}")),
        }
    }

    fn kept(&self) -> Option<WayBack> {
        newest(&self.state()).unwrap()
    }

    fn writes(&self) -> Writer {
        let goes_on = Arc::new(AtomicBool::new(true));
        let recorded = Arc::new(AtomicI64::new(0));
        let mut live = Connection::open(self.live()).unwrap();
        live.busy_handler(Some(os::retry_while_busy)).unwrap();
        let understands = schema_of(&live);
        let (on, count) = (Arc::clone(&goes_on), Arc::clone(&recorded));
        let thread = std::thread::spawn(move || {
            loop {
                let tx = live
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .unwrap();
                if !on.load(Ordering::SeqCst) || schema_of(&tx) != understands {
                    return;
                }
                tx.execute(
                    "INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor, note, detail)
                     VALUES ('unit', 1, 0, 'queued', 'claimed', 'claimed', 'old-lane', '', '{}')",
                    [],
                )
                .unwrap();
                tx.commit().unwrap();
                count.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_micros(200));
            }
        });
        test_services::until("the writer records its first transition", || {
            recorded.load(Ordering::SeqCst) > 0
        });
        Writer {
            goes_on,
            recorded,
            thread,
        }
    }
}

fn schema_of(conn: &Connection) -> i64 {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

fn written_by_the_old_lane(store: &Path) -> i64 {
    Connection::open(store)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM transition WHERE actor = 'old-lane'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn units(store: &Path) -> Vec<(i64, String, String)> {
    Connection::open(store)
        .unwrap()
        .prepare("SELECT id, title, state FROM unit ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn a_migrating_up_keeps_the_old_build_and_all_its_lanes_wrote_in_a_store_that_build_opens() {
    let world = World::on_build("build a");
    let older = world.is_at_an_older_schema();
    let before = units(&world.live());
    let writer = world.writes();
    let said = world.up(&[]).unwrap();
    let recorded = writer.ends();
    let kept = world.kept().unwrap();
    assert!(said.contains(&kept.line()), "{said}");
    assert_eq!(kept.build, Build::of(b"build a"));
    let copy = kept.dir.join("state.db");
    assert_eq!(schema_of(&Connection::open(&copy).unwrap()), older);
    assert_eq!(written_by_the_old_lane(&copy), recorded);
    assert_eq!(written_by_the_old_lane(&world.live()), recorded);
    assert_eq!(units(&copy), before);
    assert!(older < schema_of(&Connection::open(world.live()).unwrap()));

    let store = open_store(&world.state(), now()).unwrap();
    let services = tempfile::tempdir().unwrap();
    let os = crate::up::systemd().with_runtime_systemd_unit_dir(services.path());
    std::fs::write(
        services.path().join(world.keeper().systemd_unit()),
        "ExecStart=\"/new/toy\" keep\n",
    )
    .unwrap();
    while crate::run_image::tidy(&world.state(), "/new/toy", &store, &os).unwrap() {}
    let gone = world.state().join("run").join(kept.build.hex());
    assert!(!gone.exists(), "tidy ran");
    assert_eq!(Build::of_file(&kept.dir.join("toy")).unwrap(), kept.build);
}

#[test]
fn an_up_that_migrates_nothing_stops_the_old_lanes_so_all_they_wrote_is_in_the_copy() {
    let world = World::on_build("build a");
    world.has_a_member(LANE, 1);
    world.has_a_member(STACK_LANDER, tracker::STACK_LANDER_SEAT);
    let keeper = world.keeper();
    world.os.set(&keeper, RUNNING);
    let writer = world.writes();
    let goes_on = Arc::clone(&writer.goes_on);
    world.os.on_stop(move |name| {
        if name.as_str() == LANE {
            goes_on.store(false, Ordering::SeqCst);
        }
        Some(killed())
    });
    world.up(&[]).unwrap();
    let recorded = writer.ends();
    let kept = world.kept().unwrap();
    assert_eq!(
        written_by_the_old_lane(&kept.dir.join("state.db")),
        recorded
    );
    assert_eq!(written_by_the_old_lane(&world.live()), recorded);
    assert_eq!(
        world.os.stops(),
        [keeper, JobName::new(LANE).unwrap()],
        "the keeper stops first, so it starts no lane again, and a stack lander ends itself between gates"
    );
}

#[test]
fn an_up_that_cannot_copy_the_store_moves_nothing_and_stops_nothing() {
    let world = World::on_build("build a");
    world.up(&[]).unwrap();
    let last = world.kept().unwrap();
    world.runs_on("build b");
    world.has_a_member(LANE, 1);
    let mut store = open_store(&world.state(), now()).unwrap();
    store
        .sql()
        .unwrap()
        .execute_batch(
            "CREATE TABLE spare (id INTEGER PRIMARY KEY);
             PRAGMA writable_schema = ON;
             UPDATE sqlite_schema SET rootpage =
               (SELECT rootpage FROM sqlite_schema WHERE name = 'run_one_open')
             WHERE name = 'spare';
             PRAGMA writable_schema = OFF;",
        )
        .unwrap();
    let run = Runs::new(&mut store).open_run().unwrap();
    drop(store);
    let starts = |os: &Scripted| {
        os.calls()
            .iter()
            .filter(|call| matches!(call, Call::StartService { .. } | Call::InstallService(_)))
            .count()
    };
    let started = starts(&world.os);
    let refused = world.up(&["--hand-back", "--lanes", "3"]).unwrap_err();
    assert!(
        refused.contains("up moved nothing: it could not keep wf build")
            && refused.contains("the state database: "),
        "{refused}"
    );
    let mut store = open_store(&world.state(), now()).unwrap();
    assert_eq!(Runs::new(&mut store).open_run().unwrap(), run);
    assert_eq!(starts(&world.os), started);
    assert!(world.os.stops().is_empty());
    assert_eq!(world.kept(), Some(last));
}

#[test]
fn an_up_whose_old_lane_will_not_stop_moves_nothing_and_starts_its_keeper_again() {
    let world = World::on_build("build a");
    world.has_a_member(LANE, 1);
    let keeper = world.keeper();
    world.os.set(&keeper, RUNNING);
    let stops = keeper.clone();
    world.os.on_stop(move |name| (*name == stops).then(killed));
    let refused = world.up(&["--lanes", "3"]).unwrap_err();
    assert!(
        refused.contains("up moved nothing") && refused.contains(LANE),
        "{refused}"
    );
    assert_eq!(world.kept(), None);
    let mut store = open_store(&world.state(), now()).unwrap();
    assert_eq!(Runs::new(&mut store).open_run().unwrap().unwrap().lanes, 1);
    let restarted = Call::StartService {
        name: keeper,
        restart: false,
    };
    assert!(world.os.calls().contains(&restarted));
}

fn an_up_that_fails_once_the_new_keeper_is_installed_keeps_the_pair(fails_at: fn(&Call) -> bool) {
    let world = World::on_build("build a");
    let keeper = world.keeper();
    world.os.set(&keeper, RUNNING);
    world.os.on_stop(|_| Some(killed()));
    world.os.refuse_service_once_installed(move |call| {
        fails_at(call).then(|| Unreachable {
            runner: os::SERVICE_MANAGER,
            why: String::from("systemctl timed out"),
        })
    });
    let refused = world.up(&[]).unwrap_err();
    assert!(refused.contains("systemctl timed out"), "{refused}");
    let calls = world.os.calls();
    let installed = calls.iter().rev().find_map(|call| match call {
        Call::InstallService(service) => Some(Path::new(&service.command[0])),
        _ => None,
    });
    assert_eq!(
        Build::of_file(installed.unwrap()).unwrap(),
        Build::running().unwrap(),
        "the installed keeper starts the new build"
    );
    let started_again = Call::StartService {
        name: keeper,
        restart: false,
    };
    assert_eq!(calls.last(), Some(&started_again));
    let kept = world
        .kept()
        .expect("the installed keeper moves the run, so the pair it leaves stays");
    assert_eq!(kept.build, Build::of(b"build a"));
    assert_eq!(Build::of_file(&kept.dir.join("toy")).unwrap(), kept.build);
    assert_eq!(units(&kept.dir.join("state.db")), units(&world.live()));
}

#[test]
fn an_up_whose_new_keeper_does_not_start_keeps_the_build_the_run_leaves() {
    an_up_that_fails_once_the_new_keeper_is_installed_keeps_the_pair(|call| {
        matches!(call, Call::StartService { restart: true, .. })
    });
}

#[test]
fn an_up_whose_new_keeper_is_written_but_not_enabled_keeps_the_build_the_run_leaves() {
    an_up_that_fails_once_the_new_keeper_is_installed_keeps_the_pair(|call| {
        matches!(call, Call::InstallService(_))
    });
}

#[test]
fn an_up_that_fails_before_it_installs_the_new_keeper_leaves_the_last_pair() {
    let world = World::on_build("build z");
    world.up(&[]).unwrap();
    let last = world.kept().unwrap();
    world.runs_on("build a");
    let new_copy = world
        .state()
        .join("run")
        .join(Build::running().unwrap().hex());
    std::fs::remove_dir_all(&new_copy).unwrap();
    std::fs::write(&new_copy, "in the way").unwrap();
    let installs = |os: &Scripted| {
        os.calls()
            .iter()
            .filter(|call| matches!(call, Call::InstallService(_)))
            .count()
    };
    let installed = installs(&world.os);
    world.up(&[]).unwrap_err();
    assert_eq!(installs(&world.os), installed);
    assert_eq!(world.kept(), Some(last));
}

#[test]
fn an_up_on_the_runs_own_build_keeps_nothing_new_and_removes_nothing_kept() {
    let world = World::on_build("build a");
    world.up(&[]).unwrap();
    let kept = world.kept();
    assert!(kept.is_some());
    let mut store = open_store(&world.state(), now()).unwrap();
    let mut runs = Runs::new(&mut store);
    let run = runs.open_run().unwrap().unwrap();
    runs.move_to_build(&run, &Build::running().unwrap(), now)
        .unwrap();
    drop(store);
    let said = world.up(&["--lanes", "2"]).unwrap();
    assert!(!said.contains("go back to"), "{said}");
    assert_eq!(world.kept(), kept);
}

#[test]
fn an_up_run_again_after_one_cut_off_past_its_migration_leaves_the_pair_that_one_kept() {
    let world = World::on_build("build a");
    world.is_at_an_older_schema();
    world.up(&[]).unwrap();
    let kept = world.kept();
    let said = world.up(&[]).unwrap();
    assert!(!said.contains("nothing to go back to"), "{said}");
    assert_eq!(world.kept(), kept);
}

#[test]
fn an_up_from_a_build_whose_copy_is_gone_moves_and_says_it_kept_nothing() {
    let world = World::on_build("build a");
    std::fs::remove_dir_all(world.state().join("run")).unwrap();
    let said = world.up(&[]).unwrap();
    assert!(
        said.contains("kept nothing to go back to") && said.contains("is gone from"),
        "{said}"
    );
    assert_eq!(world.kept(), None);
}

#[test]
fn status_names_the_build_a_run_can_go_back_to_and_when_it_was_kept() {
    let world = World::on_build("build a");
    let shown = || {
        let mut store = open_store(&world.state(), now()).unwrap();
        let landers = crate::status::Landers {
            branch: "main",
            scopes: None,
            landing_limit: lane::LANDING_LIMIT,
            fetched_base: None,
        };
        crate::status::status(&mut store, &*world.os, now(), None, &landers, None).unwrap()
    };
    assert!(shown().way_back.is_none());
    world.up(&[]).unwrap();
    let status = shown();
    let kept = world.kept().unwrap();
    assert!(status.human().contains(&kept.line()), "{}", status.human());
    let json = serde_json::to_value(&status).unwrap();
    assert_eq!(json["way_back"]["build"], kept.build.hex());
    assert_eq!(json["way_back"]["kept_at"], now().to_string());
}
