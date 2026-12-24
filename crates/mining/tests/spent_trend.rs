#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lane::{CHECK_STEP, CheckRunTag, SESSION_STEP, stack_gate_job_tag, stack_named_tests_job_tag};
use mining::{FullCheck, StateLog, Trend, trend};
use rusqlite::{Connection, params};
use serde_json::json;
use store::Store;
use tracker::{HandOff, LanderTakes, NewUnit, Tracker};
use tracker::{Load, LoadReading, OverloadWatch};
use wf::{SignedDuration, Timestamp, UnitId};

const HOUR: i64 = 60;
const NOW: i64 = 27 * HOUR;
const SPLIT: i64 = 24 * HOUR;
const CHECK: &str = "xtask_check";

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

#[derive(Clone, Copy)]
enum By {
    Gate,
    Session,
    StackLander,
    NamedTests(&'static str),
}

#[derive(Clone, Copy)]
enum Ends {
    Exits(i32),
    AtItsLimit,
    StoppedByHand,
}

#[derive(Clone, Copy)]
struct Run {
    by: By,
    ended: i64,
    clock_minutes: i64,
    cpu_ms: Option<i64>,
    ends: Ends,
}

fn passed(by: By, ended: i64, cpu_seconds: i64) -> Run {
    Run {
        by,
        ended,
        clock_minutes: 10,
        cpu_ms: Some(cpu_seconds * 1000),
        ends: Ends::Exits(0),
    }
}

struct Machine {
    state: tempfile::TempDir,
    store: Store,
    log: Connection,
    checked: UnitId,
    rows: i64,
}

impl Machine {
    fn since(first_unit: i64) -> Machine {
        let state = tempfile::tempdir().unwrap();
        let mut store =
            Store::open(&state.path().join(wf::DATABASE_FILE), uuid::Uuid::nil()).unwrap();
        let path = wf::log_path(state.path());
        drop(logdb::open(&path, String::from("fixture"), |error| panic!("{error}")).unwrap());
        let checked = Tracker::new(&mut store)
            .add("Checked over and over", "", "issue", at(first_unit))
            .unwrap();
        Tracker::new(&mut store)
            .park(checked, "a fixture", at(first_unit))
            .unwrap();
        Machine {
            state,
            store,
            log: Connection::open(path).unwrap(),
            checked,
            rows: 0,
        }
    }

    fn step(&mut self, kind: &str, input: &serde_json::Value) -> i64 {
        self.rows += 1;
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, ?2, ?3, ?4, 0)",
            params![self.checked.0, self.rows, kind, input.to_string()],
        )
        .unwrap();
        sql.last_insert_rowid()
    }

    fn ran(&mut self, run: Run) {
        let unit = self.checked;
        let (tag, command) = match run.by {
            By::Gate => {
                self.step(CHECK_STEP, &json!({"name": CHECK}));
                (
                    format!("t{unit}.a1.s{}", self.rows),
                    json!(["cargo", "check"]),
                )
            }
            By::Session => {
                let offered = json!({"may_run": [{"name": CHECK}]});
                let effect = self.step(SESSION_STEP, &offered);
                let tag = CheckRunTag {
                    unit,
                    attempt: 1,
                    effect,
                    check: 0,
                    run: 1,
                };
                (tag.to_string(), json!(["cargo", "check"]))
            }
            By::StackLander => (
                stack_gate_job_tag(None, &format!("commit{}", self.rows), at(run.ended)),
                json!(["cargo", "--locked", "check"]),
            ),
            By::NamedTests(test) => (
                stack_named_tests_job_tag(None, &format!("commit{}", self.rows), at(run.ended)),
                json!(["cargo", "xtask", "named-tests", test]),
            ),
        };
        self.rows += 1;
        let (state, mut ending) = match run.ends {
            Ends::Exits(code) => ("exited", json!({"how": "exited", "code": code})),
            Ends::AtItsLimit | Ends::StoppedByHand => ("gone", json!({"how": "stopped"})),
        };
        if let Some(cpu_ms) = run.cpu_ms {
            ending["cpu_ns"] = json!(cpu_ms * 1_000_000);
        }
        let sql = self.store.sql().unwrap();
        sql.execute(
                "INSERT INTO job (name, tag, state, spec, launched_at, ended_at, ending) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    format!("job-{}", self.rows),
                    tag,
                    state,
                    json!({"command": command}).to_string(),
                    at(run.ended - run.clock_minutes).as_millisecond(),
                    at(run.ended).as_millisecond(),
                    ending.to_string(),
                ],
            )
            .unwrap();
        let job = sql.last_insert_rowid();
        if let Ends::AtItsLimit = run.ends {
            sql.execute(
                "INSERT INTO transition (machine, subject, from_state, to_state, event, actor, note, detail, at) VALUES ('job', ?1, 'running', 'stopping', 'stop', 'fixture', '', ?2, ?3)",
                params![
                    job,
                    json!({jobs::PAST_ITS_LIMIT: "PT30M"}).to_string(),
                    at(run.ended).as_millisecond()
                ],
            )
            .unwrap();
        }
    }

    fn runs(&mut self, runs: impl IntoIterator<Item = Run>) {
        for run in runs {
            self.ran(run);
        }
    }

    fn logs(&self, event: &str, unit: UnitId, minute: i64) {
        self.log
            .execute(
                "INSERT INTO event (at, level, target, name, invocation, fields) VALUES (?1, 'INFO', 'fixture', ?2, 'fixture', ?3)",
                params![
                    at(minute).as_microsecond(),
                    event,
                    json!({"unit": unit.0}).to_string()
                ],
            )
            .unwrap();
    }

    fn claimed(&mut self, title: &str, minute: i64) -> UnitId {
        let mut tracker = Tracker::new(&mut self.store);
        let new = NewUnit {
            title,
            kind: "issue",
            ..NewUnit::default()
        };
        let unit = tracker.add_unit(&new, at(minute)).unwrap();
        let claim = tracker
            .claim("lane-1", SignedDuration::from_hours(48), at(minute))
            .unwrap()
            .unwrap();
        assert_eq!(claim.unit.id, unit);
        unit
    }

    fn lands_by_pull_request(&mut self, finished: &[i64], merged: i64) {
        let first = finished.first().copied().unwrap_or(merged);
        let unit = self.claimed("By pull request", first - 1);
        for minute in finished {
            self.logs("fence.ready_for_review", unit, *minute);
        }
        self.logs("pull_request.merged", unit, merged);
        let sql = self.store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 0, 'pull_request_landed', '{\"commit\":\"abc\"}', 0)",
            [unit.0],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = '{}', ended_at = 0 WHERE unit = ?1",
            [unit.0],
        )
        .unwrap();
        Tracker::new(&mut self.store)
            .finish(unit, 1, "merged", at(merged))
            .unwrap();
    }

    fn lands_through_the_lander(&mut self, handed: i64, landed: i64) {
        let unit = self.claimed("Through the lander", handed - 1);
        let mut tracker = Tracker::new(&mut self.store);
        let hand_off = HandOff {
            commit: String::from("abc"),
            base: String::from("base"),
            checked: json!({}),
            checks: json!([]),
            scope: None,
        };
        tracker.hand_off(unit, 1, &hand_off, at(handed)).unwrap();
        let taken = tracker
            .take(at(handed), None, &LanderTakes::Every)
            .unwrap()
            .unwrap();
        tracker
            .land(unit, taken.candidate.id, "def", at(landed))
            .unwrap();
    }

    fn lane_works(&self, from: i64, until: i64, working: (i64, i64)) {
        let span = |parent: Option<i64>, name: &str, fields: serde_json::Value, from, until| {
            self.log
                .execute(
                    "INSERT INTO span (parent, invocation, name, target, fields, opened_at, closed_at) VALUES (?1, 'lane', ?2, 'fixture', ?3, ?4, ?5)",
                    params![
                        parent,
                        name,
                        fields.to_string(),
                        at(from).as_microsecond(),
                        at(until).as_microsecond()
                    ],
                )
                .unwrap();
            self.log.last_insert_rowid()
        };
        let process = span(None, "cmd", json!({"command": "lane"}), from, until);
        span(
            Some(process),
            "lane",
            json!({"holder": "lane-1"}),
            from,
            from,
        );
        let run = json!({"unit": self.checked.0, "attempt": 1, "holder": "lane-1"});
        span(Some(process), "run", run, working.0, working.1);
    }

    fn trend(&self) -> Trend {
        trend(
            &StateLog::open(self.state.path()).unwrap(),
            self.store.sql().unwrap(),
            SignedDuration::from_hours(3),
            SignedDuration::from_hours(24),
            at(NOW),
            &|_| Ok(false),
        )
        .unwrap()
    }
}

fn row(trend: &Trend, figure: &str) -> [String; 2] {
    let said = trend.human();
    let line = said
        .lines()
        .find(|line| line.starts_with(figure))
        .unwrap_or_else(|| panic!("no {figure} in:\n{said}"));
    let cells: Vec<&str> = line
        .split("  ")
        .map(str::trim)
        .filter(|cell| !cell.is_empty())
        .collect();
    let [_, since, before] = cells.as_slice() else {
        panic!("{line} has no two figures");
    };
    [String::from(*since), String::from(*before)]
}

#[test]
fn a_check_that_takes_twice_the_processor_time_in_the_same_time_on_the_clock_shows_it() {
    let mut machine = Machine::since(0);
    machine.runs([1800, 1900, 9000].map(|cpu| passed(By::Gate, 2 * HOUR, cpu)));
    machine.runs([3700, 3800, 4000].map(|cpu| passed(By::Gate, SPLIT + HOUR, cpu)));
    let trend = machine.trend();
    assert_eq!(
        row(&trend, "xtask_check (gate check), processor time, median"),
        ["1h 3m 20s", "31m 40s"]
    );
    assert_eq!(
        row(
            &trend,
            "xtask_check (gate check), time on the clock, median"
        ),
        ["10m", "10m"]
    );
    let json = serde_json::to_value(&trend).unwrap();
    let check = &json["checks"][0];
    assert_eq!(
        (&check["check"], &check["run_by"]),
        (&json!(CHECK), &json!("gate"))
    );
    assert_eq!(check["since"]["median_cpu_ms"], 3_800_000);
    assert_eq!(check["before"]["median_cpu_ms"], 1_900_000);
}

#[test]
fn a_run_that_failed_early_never_makes_a_check_read_as_cheaper_but_counts_as_work_done() {
    let mut machine = Machine::since(0);
    machine.lands_through_the_lander(HOUR, 2 * HOUR);
    machine.lands_through_the_lander(SPLIT + 1, SPLIT + HOUR);
    machine.runs([passed(By::StackLander, HOUR, 2000); 3]);
    machine.runs([passed(By::StackLander, SPLIT + HOUR, 3000); 3]);
    machine.runs(
        [Run {
            ends: Ends::Exits(1),
            ..passed(By::StackLander, SPLIT + HOUR, 5)
        }; 7],
    );
    let trend = machine.trend();
    let check = "cargo --locked check (stack lander)";
    assert_eq!(
        row(&trend, &format!("{check}, processor time, median")),
        ["50m", "33m 20s"]
    );
    assert_eq!(
        row(&trend, &format!("{check}, runs per landed change")),
        ["10.00", "3.00"]
    );
}

#[test]
fn a_check_that_slows_past_its_time_limit_still_shows_the_rise() {
    let mut machine = Machine::since(0);
    machine.runs([passed(By::Gate, HOUR, 1900); 10]);
    machine.runs([passed(By::Gate, SPLIT + HOUR, 3000); 2]);
    machine.runs(
        [Run {
            clock_minutes: 30,
            ends: Ends::AtItsLimit,
            ..passed(By::Gate, SPLIT + HOUR, 4200)
        }; 4],
    );
    let trend = machine.trend();
    assert_eq!(
        row(&trend, "xtask_check (gate check), processor time, median"),
        [
            "at least 1h 10m (4 of 6 stopped at the time limit)",
            "31m 40s"
        ]
    );
    assert_eq!(
        row(
            &trend,
            "xtask_check (gate check), time on the clock, median"
        ),
        ["at least 30m (4 of 6 stopped at the time limit)", "10m"]
    );
}

#[test]
fn processor_time_lost_with_a_run_stopped_at_its_limit_is_counted_openly() {
    let mut machine = Machine::since(0);
    machine.runs([passed(By::Gate, HOUR, 1800); 3]);
    machine.runs([passed(By::Gate, SPLIT + HOUR, 1800); 3]);
    machine.ran(Run {
        clock_minutes: 30,
        cpu_ms: None,
        ends: Ends::AtItsLimit,
        ..passed(By::Gate, SPLIT + HOUR, 0)
    });
    assert_eq!(
        row(
            &machine.trend(),
            "xtask_check (gate check), processor time, median"
        ),
        [
            "at least 30m (1 of 4 stopped at the time limit, known for 3 of 4)",
            "30m"
        ]
    );
}

#[test]
fn while_every_run_fails_after_all_its_tests_the_check_keeps_its_medians() {
    let mut machine = Machine::since(0);
    machine.runs([1800, 1900, 2000].map(|cpu| passed(By::Gate, HOUR, cpu)));
    let failed = |cpu, ends| Run {
        ends,
        ..passed(By::Gate, SPLIT + HOUR, cpu)
    };
    machine.runs([3700, 3800, 3900].map(|cpu| failed(cpu, Ends::Exits(1))));
    machine.runs([failed(40, Ends::Exits(1)); 5]);
    machine.runs([failed(9000, Ends::StoppedByHand); 5]);
    let trend = machine.trend();
    assert_eq!(
        row(&trend, "xtask_check (gate check), processor time, median"),
        ["1h 3m 20s", "31m 40s"]
    );
    let since = trend.checks[0].runs.since;
    assert_eq!((since.runs, since.whole), (13, 3));
}

#[test]
fn each_who_ran_a_check_has_a_row_and_gate_and_sessions_repeat_the_same_work() {
    let mut machine = Machine::since(0);
    machine.lands_through_the_lander(HOUR, 2 * HOUR);
    for (by, before, since) in [
        (By::Gate, 60, 120),
        (By::Session, 180, 240),
        (By::StackLander, 300, 360),
    ] {
        machine.runs([passed(by, HOUR, before); 3]);
        machine.runs([passed(by, SPLIT, since); 3]);
    }
    let trend = machine.trend();
    for (check, figures) in [
        ("xtask_check (gate check)", ["2m", "1m"]),
        ("xtask_check (a session's own run)", ["4m", "3m"]),
        ("cargo --locked check (stack lander)", ["6m", "5m"]),
    ] {
        assert_eq!(
            row(&trend, &format!("{check}, processor time, median")),
            figures
        );
    }
    assert_eq!(
        row(
            &trend,
            "xtask_check (gate and sessions), runs per landed change"
        ),
        ["not known", "6.00"]
    );
}

#[test]
fn runs_of_different_named_tests_count_as_one_check_that_names_no_test() {
    let mut machine = Machine::since(0);
    machine.lands_through_the_lander(HOUR, 2 * HOUR);
    machine.lands_through_the_lander(SPLIT + 1, SPLIT + HOUR);
    for ended in [HOUR, SPLIT + HOUR] {
        machine.runs([passed(By::StackLander, ended, 600); 3]);
        machine.runs(
            ["a.rs: greets", "b.rs: waves"].map(|test| passed(By::NamedTests(test), ended, 60)),
        );
    }
    let trend = machine.trend();
    assert_eq!(
        trend.checks.iter().map(|of| &of.check).collect::<Vec<_>>(),
        [
            &FullCheck::StackLander(String::from("cargo --locked check")),
            &FullCheck::StackLander(String::from("named tests")),
        ]
    );
    assert_eq!(
        row(&trend, "named tests (stack lander), runs per landed change"),
        ["2.00", "2.00"]
    );
    let said = trend.human();
    assert!(
        !said.contains("greets") && !said.contains("waves"),
        "{said}"
    );
}

#[test]
fn a_check_with_two_whole_runs_in_a_period_is_named_without_a_median() {
    let mut machine = Machine::since(0);
    machine.runs([passed(By::Gate, HOUR, 60); 3]);
    machine.runs([passed(By::Gate, SPLIT + HOUR, 60); 2]);
    let trend = machine.trend();
    assert_eq!(trend.checks[0].check, FullCheck::Gate(String::from(CHECK)));
    assert_eq!(trend.checks[0].runs.since.median_cpu_ms, None);
    let said = trend.human();
    assert!(!said.contains("processor time"), "{said}");
    assert!(
        said.ends_with("No median, with fewer than 3 whole runs in one of the periods: xtask_check (gate check)"),
        "{said}"
    );
}

#[test]
fn processor_time_not_kept_reads_not_known_and_a_little_of_it_never_reads_as_zero() {
    let mut machine = Machine::since(0);
    machine.runs(
        [Run {
            cpu_ms: Some(193),
            ..passed(By::Gate, HOUR, 0)
        }; 3],
    );
    machine.runs(
        [Run {
            cpu_ms: None,
            ..passed(By::Gate, SPLIT + HOUR, 0)
        }; 3],
    );
    assert_eq!(
        row(
            &machine.trend(),
            "xtask_check (gate check), processor time, median"
        ),
        ["not known", "under 1s"]
    );
}

#[test]
fn a_period_in_which_nothing_landed_says_so_and_knows_no_median_and_no_runs_per_change() {
    let mut machine = Machine::since(0);
    machine.lands_through_the_lander(HOUR, 2 * HOUR);
    machine.runs([passed(By::Gate, HOUR, 60); 4]);
    machine.runs([passed(By::Gate, SPLIT + HOUR, 60); 4]);
    let trend = machine.trend();
    assert_eq!(
        row(&trend, "changes landed per hour"),
        ["none landed", "0.04 (1 landed)"]
    );
    assert_eq!(
        row(&trend, "finished to landed, median"),
        ["not known", "1h"]
    );
    assert_eq!(
        row(
            &trend,
            "xtask_check (gate and sessions), runs per landed change"
        ),
        ["not known", "4.00"]
    );
    let since = serde_json::to_value(&trend).unwrap()["periods"]["since"].clone();
    assert_eq!(since["landed"], 0);
    assert_eq!(since["finished_to_landed_ms"], json!(null));
}

#[test]
fn a_change_waits_to_land_from_the_first_time_it_was_finished_however_it_lands() {
    let mut machine = Machine::since(0);
    machine.lands_through_the_lander(HOUR, HOUR + 20);
    machine.lands_by_pull_request(&[SPLIT - HOUR, SPLIT + HOUR], SPLIT + 2 * HOUR);
    let trend = machine.trend();
    assert_eq!(row(&trend, "finished to landed, median"), ["3h", "20m"]);

    machine.lands_by_pull_request(&[], SPLIT + 2 * HOUR);
    assert_eq!(
        row(&machine.trend(), "finished to landed, median"),
        ["3h (known for 1 of 2)", "20m"]
    );
}

#[test]
fn a_period_from_before_the_first_unit_is_not_known_and_one_it_cuts_counts_from_that_unit() {
    let young = Machine::since(SPLIT + HOUR);
    assert_eq!(
        row(&young.trend(), "changes landed per hour"),
        ["none landed", "not known"]
    );
    let mut cut = Machine::since(SPLIT - 2 * HOUR);
    cut.lands_through_the_lander(SPLIT - HOUR, SPLIT - 1);
    assert_eq!(
        row(&cut.trend(), "changes landed per hour"),
        ["none landed", "0.50 (1 landed)"]
    );
}

#[test]
fn lane_time_unused_is_a_share_of_the_time_a_lane_ran() {
    let machine = Machine::since(0);
    machine.lane_works(SPLIT - 10 * HOUR, SPLIT, (SPLIT - 10 * HOUR, SPLIT - HOUR));
    assert_eq!(
        row(&machine.trend(), "lane time idle or held back"),
        ["not known, no lane ran", "10%"]
    );
}

fn load_line(trend: &Trend) -> String {
    let said = trend.human();
    said.lines()
        .find(|line| line.starts_with("load over the last hour"))
        .unwrap_or_else(|| panic!("no load in:\n{said}"))
        .to_owned()
}

#[test]
fn the_trend_shows_the_load_of_the_last_hour_beside_the_threads_or_why_it_is_not_known() {
    let mut machine = Machine::since(0);
    assert_eq!(
        load_line(&machine.trend()),
        "load over the last hour: not known, since no keeper of a run here read it (it does every minute while a run is open)"
    );
    let mut reads = |ago: i64, load: Load| {
        OverloadWatch::new(&mut machine.store)
            .read(LoadReading {
                at: at(NOW - ago),
                load,
            })
            .unwrap();
        machine.trend()
    };
    let known = |load: f64| Load::Known {
        threads: 24,
        load,
        cpu_used_ms: None,
    };
    reads(HOUR + 1, known(900.0));
    reads(2, known(80.0));
    let trend = reads(1, known(103.0));
    assert_eq!(
        load_line(&trend),
        "load over the last hour: 91.5 on average and 103.0 at most, on 24 threads"
    );
    assert_eq!(
        serde_json::to_value(&trend).unwrap()["load"],
        json!({"machine": "known", "threads": 24, "average": 91.5, "highest": 103.0, "readings": 2})
    );
    let trend = reads(
        0,
        Load::Unknown {
            why: String::from("cannot read /proc/loadavg"),
        },
    );
    assert_eq!(
        load_line(&trend),
        "load over the last hour: not known, cannot read /proc/loadavg"
    );
}
