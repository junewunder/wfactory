use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use lane::{ClaudeCode, RunsAt, Script, Worker, WorkerChoice};
use serde_json::{Value, json};
use store::Store;
use tracker::{ModelAndEffort, NextDiffers, RunId, Stated, StatedBy};

use super::{Db, NO_SCOPES, add, at, claim, job_request, status, up};
use crate::output::Render;
use crate::status::{LaneLine, Page, SessionLine, Shows, Status, sessions};

const PATIENT: Duration = Duration::from_secs(60);
const CALLED: i64 = 100;
const NOW: i64 = 850;

struct Session {
    _dirs: [tempfile::TempDir; 2],
    db: Db,
    store: Store,
    os: test_services::Scripted,
    output: PathBuf,
}

fn asked(worker: Option<&str>) -> Value {
    json!({
        "prompt": "fix it",
        "time_limit": "PT1H",
        "may_run": [],
        "worker": worker.map(WorkerChoice::named),
    })
}

fn since_1970(second: i64) -> Duration {
    Duration::from_secs(at(second).as_second().try_into().unwrap())
}

impl Session {
    fn of(kind: &str, input: &Value) -> Session {
        let db = Db::new();
        let mut store = db.store();
        up(&mut store, 0);
        add(&mut store, "print the greeting", &[], 1);
        let claimed = claim(&mut store, 2);
        let (unit, attempt) = (claimed.unit.id, claimed.attempt);
        store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, ?2, 1, ?3, ?4, ?5)",
                rusqlite::params![
                    unit.0,
                    attempt,
                    kind,
                    input.to_string(),
                    at(3).as_millisecond()
                ],
            )
            .unwrap();
        let os = test_services::Scripted::new();
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let tree = dirs[1].path().to_str().unwrap();
        let mut request = job_request("agent", tree, dirs[0].path());
        request.tag = Some(format!("t{unit}.a{attempt}.s1"));
        let job = jobs::Jobs::new(&mut store, &os)
            .launch(&request, "lane", at(3))
            .unwrap();
        os.set(
            &job.name,
            os::Observed::Running {
                pid: 1,
                memory_in_use: None,
            },
        );
        std::fs::create_dir_all(job.spec.output.parent().unwrap()).unwrap();
        Session {
            _dirs: dirs,
            db,
            store,
            os,
            output: job.spec.output,
        }
    }

    fn writes(&self, text: &str, second: i64) {
        let mut file = std::fs::File::options()
            .create(true)
            .append(true)
            .open(&self.output)
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + since_1970(second))
            .unwrap();
    }

    fn lines(&mut self, limit: Duration) -> Vec<SessionLine> {
        let claude = ClaudeCode::new("m");
        let script = Script { command: vec![] };
        let worker_for = |choice: &WorkerChoice| match choice.name.as_deref() {
            None => Some(&claude as &dyn Worker),
            Some("script") => Some(&script as &dyn Worker),
            Some(_) => None,
        };
        sessions(&mut self.store, &self.os, at(NOW), worker_for, limit).unwrap()
    }

    fn status(&mut self) -> Status {
        let mut shown = status(&mut self.store, &self.os, at(NOW), None, &NO_SCOPES, None).unwrap();
        shown.sessions = self.lines(PATIENT);
        shown
    }

    fn says(&mut self) -> String {
        let text = self.status().human();
        let mut lines = text.lines();
        let lane = lines.find(|line| line.starts_with("  lane-1")).unwrap();
        assert!(lane.contains("unit 1 at attempt 1"), "{text}");
        lines.next().unwrap().trim_start().to_owned()
    }
}

fn calls(id: &str, command: &str, called_at: Timestamp) -> String {
    let event = json!({
        "type": "assistant",
        "timestamp": called_at.to_string(),
        "message": { "content": [
            { "type": "tool_use", "id": id, "name": "Bash", "input": { "command": command } },
        ] },
    });
    format!("{event}\n")
}

fn answers(id: &str) -> String {
    let event = json!({
        "type": "user",
        "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": "ok" }] },
    });
    format!("{event}\n")
}

#[test]
fn a_session_that_opened_a_call_and_stands_still_names_the_tool_and_for_how_long_it_is_open() {
    let mut session = Session::of("session", &asked(None));
    session.writes(&calls("a", "cargo test -p toy", at(CALLED)), CALLED);
    let open = "session: Bash `cargo test -p toy` open for 12m 30s, last output 12m 30s ago";
    assert_eq!(session.says(), open);

    session.writes(&answers("a")[..20], CALLED);
    assert_eq!(session.says(), open, "a half-written line changes nothing");
}

#[test]
fn a_session_that_stopped_writing_between_calls_gives_the_time_of_its_last_output() {
    let mut session = Session::of("session", &asked(None));
    session.writes(&calls("a", "make", at(CALLED)), CALLED);
    session.writes(&answers("a"), 250);
    assert_eq!(
        session.says(),
        "session: last called Bash `make` 12m 30s ago, which has ended, last output 10m ago"
    );
    let json = serde_json::to_value(session.status()).unwrap();
    assert_eq!(
        json["sessions"][0],
        json!({
            "unit": 1,
            "attempt": 1,
            "step": "session",
            "job": 1,
            "runs_at": null,
            "last_output": at(250).to_string(),
            "last_call": {
                "tool": "Bash",
                "input": "make",
                "called_at": at(CALLED).to_string(),
                "open": false,
                "earlier_open": 0,
            },
        })
    );
}

#[test]
fn a_worker_that_cannot_name_tools_or_is_no_longer_registered_gives_only_its_last_output() {
    for name in ["script", "gone"] {
        let mut session = Session::of("session", &asked(Some(name)));
        assert_eq!(session.says(), "session: nothing written yet");
        session.writes(&calls("a", "make", at(CALLED)), CALLED);
        assert_eq!(session.says(), "session: last output 12m 30s ago", "{name}");
    }
}

#[test]
fn a_review_in_flight_is_shown_as_a_session_is() {
    let review = json!({ "prompt": "review it", "time_limit": "PT1H", "commit": "c1" });
    let mut session = Session::of("review", &review);
    session.writes(&calls("a", "make", at(CALLED)), CALLED);
    assert!(session.says().starts_with("review: Bash `make` open for"));
}

#[test]
fn a_job_of_another_step_and_a_session_whose_job_ended_are_no_session_in_flight() {
    let mut check = Session::of("check", &json!({}));
    assert_eq!(check.lines(PATIENT), []);

    let mut session = Session::of("session", &asked(None));
    assert_eq!(session.lines(PATIENT).len(), 1);
    let job = jobs::Jobs::new(&mut session.store, &session.os)
        .list(None)
        .unwrap()
        .remove(0);
    session.os.set(&job.name, os::Observed::Absent);
    assert_eq!(session.lines(PATIENT), []);
}

#[test]
fn a_session_of_50_mb_is_read_only_at_its_end() {
    let mut session = Session::of("session", &asked(None));
    session.writes(&calls("a", "make", at(CALLED)), CALLED);
    let file = std::fs::File::options()
        .write(true)
        .open(&session.output)
        .unwrap();
    file.set_len(50_000_000).unwrap();
    session.writes("\n", CALLED);
    assert_eq!(
        session.says(),
        "session: last output 12m 30s ago",
        "the call at the start of the file is found only by reading all of it"
    );
    session.writes(&calls("b", "make test", at(CALLED)), CALLED);
    assert!(session.says().contains("Bash `make test` open for"));
}

#[test]
fn an_input_is_left_out_when_the_secrets_to_hide_in_it_are_not_read_in_time() {
    let mut session = Session::of("session", &asked(None));
    session.writes(&calls("a", "curl localhost", at(CALLED)), CALLED);
    let line = session.lines(Duration::ZERO).remove(0);
    let json = serde_json::to_string(&line).unwrap();
    assert!(
        !json.contains("curl") && json.contains("input_left_out"),
        "{json}"
    );
    let said = line.says(at(NOW));
    assert!(
        said.starts_with("session: Bash (input left out: "),
        "{said}"
    );
}

#[test]
fn a_session_no_lane_shown_holds_is_shown_by_its_unit() {
    let mut session = Session::of("session", &asked(None));
    session.writes(&calls("a", "make", at(CALLED)), CALLED);
    let mut shown = session.status();
    shown.lanes.clear();
    let text = shown.human();
    let line = "  unit 1 at attempt 1, held by no lane shown: session: Bash `make` open for";
    assert!(text.contains(line), "{text}");
}

#[test]
fn the_page_shows_what_a_session_calls_and_keeps_its_input_out_of_titles_only() {
    let mut session = Session::of("session", &asked(None));
    session.writes(&calls("a", "make <all>", at(CALLED)), CALLED);
    let shown = session.status();
    let mut store = session.db.store();
    for (shows, has_input) in [(Shows::Everything, true), (Shows::TitlesOnly, false)] {
        let page = Page::of("toy", &shown, &mut store, shows, TimeZone::UTC).unwrap();
        let html = page.html();
        assert!(html.contains("session: Bash open for 12m 30s"), "{html}");
        assert_eq!(html.contains("make &lt;all&gt;"), has_input, "{html}");
    }
}

fn stated(value: Option<&str>, by: StatedBy) -> Stated {
    Stated {
        value: value.map(str::to_owned),
        by,
    }
}

fn high_and_next(next: Option<NextDiffers>) -> RunsAt {
    RunsAt {
        worker: String::from("default"),
        provider: String::from("claude"),
        at: ModelAndEffort {
            model: stated(Some("example-model-20300101"), StatedBy::Worker),
            effort: stated(Some("high"), StatedBy::Run(RunId(1))),
        },
        next,
    }
}

fn low_next() -> NextDiffers {
    NextDiffers {
        effort: Some(stated(Some("low"), StatedBy::Run(RunId(1)))),
        ..NextDiffers::default()
    }
}

#[test]
fn status_and_its_page_name_what_a_session_started_with_and_what_the_next_one_will_have() {
    let mut session = Session::of("session", &asked(None));
    let mut shown = session.status();
    let text = shown.human();
    let not_recorded = "      model and effort not recorded: an earlier wf started it\n";
    assert!(text.contains(not_recorded), "{text}");

    shown.sessions[0].runs_at = Some(high_and_next(Some(low_next())));
    let started = "worker default, model example-model-20300101, effort high";
    let next = "the next session differs: effort low";
    let text = shown.human();
    assert!(
        text.contains(&format!("\n      {started}\n      {next}\n")),
        "{text}"
    );
    let mut store = session.db.store();
    let page = Page::of("toy", &shown, &mut store, Shows::TitlesOnly, TimeZone::UTC).unwrap();
    let html = page.html();
    assert!(html.contains(started) && html.contains(next), "{html}");

    shown.sessions[0].runs_at.as_mut().unwrap().at.effort = stated(None, StatedBy::Provider);
    let text = shown.human();
    assert!(text.contains(" the provider's default effort\n"), "{text}");
}

#[test]
fn ten_lanes_with_a_session_each_keep_their_model_and_effort_within_80_columns() {
    let mut session = Session::of("session", &asked(None));
    let mut shown = session.status();
    let line = shown.sessions.remove(0);
    shown.lanes.clear();
    for n in 1..=10 {
        shown.lanes.push(LaneLine {
            issue_people: None,
            lane: format!("lane-{n}"),
            running: true,
            job: None,
            unit: Some(1000 + n),
            attempt: Some(1),
            step: Some(String::from("session")),
            since: Some(at(3)),
            step_job: None,
            left_down: None,
            next_try: None,
            idle: None,
        });
        let long = "example-model-with-a-long-name-20310101";
        let next = NextDiffers {
            model: Some(stated(Some(long), StatedBy::Program)),
            ..low_next()
        };
        let mut runs_at = high_and_next((n % 2 == 0).then_some(next));
        runs_at.at.model.value = Some(String::from(long));
        shown.sessions.push(SessionLine {
            unit: 1000 + n,
            runs_at: Some(runs_at),
            ..line.clone()
        });
    }
    let text = shown.human();
    let lanes: Vec<&str> = text
        .lines()
        .skip_while(|line| !line.starts_with("  lane-1:"))
        .take_while(|line| line.starts_with("  "))
        .collect();
    assert_eq!(text.matches("worker default").count(), 10, "{text}");
    assert_eq!(
        text.matches("the next session differs").count(),
        5,
        "{text}"
    );
    for line in lanes {
        assert!(line.chars().count() <= 80, "{line}");
    }
}
