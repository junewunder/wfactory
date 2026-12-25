use std::path::{Path, PathBuf};

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use os::Observed;
use test_services::Scripted;
use tracker::{Acting, Run, RunId, Runs, Tracker, Up};

use super::Factory;
use crate::cli::{DownArgs, FactoryCli, FactoryCommand};
use crate::commands::{DATABASE_FILE, open_store};
use crate::output::Render;
use crate::up::DownLine;

fn at(minutes: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minutes * 60).unwrap()
}

fn asked(words: &[&str]) -> Result<DownArgs, clap::Error> {
    let cli = FactoryCli::try_parse_from(["f", "down"].iter().chain(words))?;
    match cli.command {
        FactoryCommand::Down(args) => Ok(args),
        other => panic!("{other:?}"),
    }
}

struct Fleet {
    _dir: tempfile::TempDir,
    state_dir: PathBuf,
    os: Scripted,
}

impl Fleet {
    fn new() -> Fleet {
        let dir = tempfile::tempdir().unwrap();
        Fleet {
            state_dir: dir.path().join("state"),
            _dir: dir,
            os: Scripted::new(),
        }
    }

    fn with_a_session() -> Fleet {
        let fleet = Fleet::new();
        std::fs::create_dir_all(&fleet.state_dir).unwrap();
        let mut store = open_store(&fleet.state_dir, at(0)).unwrap();
        let up = Up {
            lanes: Some(2),
            only: tracker::Only::Labels(vec![String::from("docs")]),
            ..Up::default()
        };
        Runs::new(&mut store).up(&up, at(0)).unwrap();
        let mut tracker = Tracker::new(&mut store);
        tracker.add("say hello", "", "unit", at(0)).unwrap();
        let day = SignedDuration::from_hours(24);
        let claim = tracker.claim("lane-1", day, at(0)).unwrap().unwrap();
        let (unit, attempt) = (claim.unit.id, claim.attempt);
        store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, ?2, 0, 'session', '{}', ?3)",
                rusqlite::params![unit.0, attempt, at(0).as_millisecond()],
            )
            .unwrap();
        fleet.os.on_start(|_| {
            vec![Observed::Running {
                pid: 7,
                memory_in_use: None,
            }]
        });
        let request = jobs::Request {
            merge_check: false,
            sandbox: None,
            command: vec![String::from("session")],
            dir: fleet.state_dir.clone(),
            env: Default::default(),
            output_dir: fleet.state_dir.join("jobs"),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            stop_timeout: std::time::Duration::from_secs(1),
            time_limit: None,
            tag: Some(format!("t{unit}.a{attempt}.s0")),
        };
        jobs::Jobs::new(&mut store, &fleet.os)
            .launch(&request, "lane-1", at(0))
            .unwrap();
        fleet
    }

    fn database(&self) -> PathBuf {
        self.state_dir.join(DATABASE_FILE)
    }

    fn rows(&self) -> Vec<String> {
        let conn = rusqlite::Connection::open(self.database()).unwrap();
        let mut rows = Vec::new();
        for table in ["run", "unit", "effect", "job", "transition", "meta"] {
            let mut every = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
            let columns = every.column_count();
            let read = every
                .query_map([], |row| {
                    (0..columns)
                        .map(|column| Ok(format!("{:?}", row.get_ref(column)?)))
                        .collect::<Result<Vec<_>, rusqlite::Error>>()
                })
                .unwrap();
            rows.extend(read.map(|row| format!("{table}: {:?}", row.unwrap())));
        }
        rows
    }

    fn run(&self) -> Run {
        let mut store = open_store(&self.state_dir, at(0)).unwrap();
        Runs::new(&mut store).get(RunId(1)).unwrap()
    }

    fn down(&self, words: &[&str], minute: i64) -> DownLine {
        let clock = || at(minute);
        Factory::new("f")
            .downed(
                &self.os,
                &asked(words).unwrap(),
                &Acting::default(),
                &self.state_dir,
                &clock,
            )
            .unwrap()
    }

    fn previewed(&self, words: &[&str], minute: i64) -> anyhow::Result<DownLine> {
        Factory::new("f").down_previewed(&asked(words).unwrap(), &self.state_dir, at(minute))
    }
}

fn units_of(line: &DownLine) -> Vec<String> {
    line.human().lines().skip(1).map(String::from).collect()
}

fn left_in(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    names
}

#[test]
fn down_takes_a_grace_alone_and_its_dry_run_lists_what_it_then_does_and_changes_nothing() {
    let fleet = Fleet::with_a_session();
    let (rows, files, calls) = (fleet.rows(), left_in(&fleet.state_dir), fleet.os.calls());
    let words = ["--grace", "90m", "--dry-run"];
    let previewed = fleet.previewed(&words, 57).unwrap();
    assert_eq!(fleet.rows(), rows);
    assert_eq!(left_in(&fleet.state_dir), files);
    assert_eq!(fleet.os.calls(), calls);
    let text = previewed.human();
    assert!(
        text.starts_with("nothing changed. down would do this to run 1: lanes stop claiming"),
        "{text}"
    );

    let before = fleet.run();
    let downed = fleet.down(&["--grace", "90m"], 57);
    assert_eq!(downed.in_flight, previewed.in_flight);
    let listed = units_of(&downed);
    assert_eq!(listed, units_of(&previewed));
    assert_eq!(listed.len(), 1, "{listed:?}");
    let says = "unit 1 \"say hello\" (attempt 1, claimed): its session has run 57 minutes and is stopped at ";
    assert!(listed[0].contains(says), "{listed:?}");
    let expected = Run {
        until: Some(at(57)),
        grace: SignedDuration::from_mins(90),
        ..before
    };
    assert_eq!(fleet.run(), expected, "the run's other settings stay");

    let later = fleet.down(&["--grace", "2h"], 100);
    assert_eq!(
        later.in_flight[0].at_down,
        lane::AtDown::SessionStops {
            session_since: at(0),
            stops_at: at(57 + 120)
        },
        "a second grace is counted from the first down"
    );
    let now = fleet.down(&["--now"], 101).human();
    assert!(now.starts_with("run 1: stopping now"), "{now}");
    assert!(
        now.ends_with("has run 101 minutes and is stopped now"),
        "{now}"
    );
}

#[test]
fn down_refuses_now_with_a_grace_and_a_dry_run_where_no_run_is_open() {
    for refused in [
        &["--now", "--grace", "90m"][..],
        &["--grace", "0s", "--now"],
        &["--grace", "soon"],
    ] {
        assert!(asked(refused).is_err(), "{refused:?}");
    }
    let fleet = Fleet::new();
    let refused = fleet.previewed(&["--dry-run"], 0).unwrap_err();
    assert_eq!(refused.to_string(), tracker::Error::NoOpenRun.to_string());
    assert!(!fleet.state_dir.exists(), "a dry run makes no state");
}

#[test]
fn down_once_landed_previews_what_it_then_does_and_a_dry_run_changes_nothing() {
    let fleet = Fleet::with_a_session();
    let (rows, files) = (fleet.rows(), left_in(&fleet.state_dir));
    let words = ["--once-landed", "--latest", "2h"];
    let args = asked(&words).unwrap();
    let previewed = super::run_changes::finish_previewed(&args, &fleet.state_dir, at(57)).unwrap();
    assert_eq!(fleet.rows(), rows);
    assert_eq!(left_in(&fleet.state_dir), files);
    let clock = || at(57);
    let line = super::run_changes::finishes(
        &fleet.os,
        &args,
        &Acting::default(),
        &fleet.state_dir,
        &clock,
    )
    .unwrap();
    assert_eq!(
        (&line.to_finish, &line.run),
        (&previewed.to_finish, &previewed.run)
    );
    let text = line.human();
    for part in [
        String::from("run 1: lanes claim nothing new, and the run ends once nothing is in flight"),
        format!(
            "at {} its grace of 20m",
            crate::up::local_time(at(57 + 120))
        ),
        String::from("\n  waits for unit 1 \"say hello\" (attempt 1, claimed)"),
    ] {
        assert!(text.contains(&part), "{part}: {text}");
    }
    assert_eq!(fleet.run().until, None, "the run has not stopped");
}

#[test]
fn down_takes_a_last_moment_only_with_once_landed_and_neither_with_a_grace() {
    for refused in [
        &["--latest", "2h"][..],
        &["--once-landed", "--now"],
        &["--once-landed", "--grace", "5m"],
        &["--once-landed", "--latest", "none"],
    ] {
        assert!(asked(refused).is_err(), "{refused:?}");
    }
    let fleet = Fleet::with_a_session();
    let passed = asked(&["--once-landed", "--latest", "2001-01-01T00:00:00Z"]).unwrap();
    let refused = super::run_changes::finish_previewed(&passed, &fleet.state_dir, at(1));
    assert!(refused.unwrap_err().to_string().contains("has passed"));
}
