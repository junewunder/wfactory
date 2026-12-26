#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use mining::{Asked, Comparison, OfferKind, Side, Sides, StateLog, ToolVerdict, Verdict, friction};
use serde_json::{Value, json};

const DETOUR: &str = "just check";
const OLD: &str = "aa";
const NEW: &str = "bb";
const SPLIT: i64 = 1000;

#[derive(Debug, Clone)]
struct Ran {
    at: i64,
    unit: i64,
    commands: Vec<&'static str>,
    build: Option<&'static str>,
    offered: bool,
    starts: Vec<&'static str>,
    calls_lost: bool,
    logged_twice: bool,
}

fn ran(at: i64) -> Ran {
    Ran {
        at,
        unit: 1,
        commands: vec!["git status"],
        build: None,
        offered: false,
        starts: Vec::new(),
        calls_lost: false,
        logged_twice: false,
    }
}

impl Ran {
    fn detoured(mut self) -> Ran {
        self.commands.push(DETOUR);
        self
    }

    fn on(self, build: &'static str) -> Ran {
        Ran {
            build: Some(build),
            ..self
        }
    }
}

fn side(from: i64, sessions: i64, with_it: i64) -> Vec<Ran> {
    (0..sessions)
        .map(|n| {
            let session = Ran {
                unit: 1 + n % 4,
                ..ran(from + n)
            };
            if n < with_it {
                session.detoured()
            } else {
                session
            }
        })
        .collect()
}

fn build(digits: &str) -> String {
    digits.repeat(32)
}

fn state_with(sessions: &[Ran]) -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    for title in ["one", "two", "three", "four"] {
        wf::add_unit(state.path(), title, "", "fix").unwrap();
    }
    let store = rusqlite::Connection::open(state.path().join(wf::DATABASE_FILE)).unwrap();
    let (layer, guard) = logdb::open(
        &wf::log_path(state.path()),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    let jobs = |session: &Ran| -> Vec<Value> {
        let offered = [
            json!({"name": "test", "command": ["just", "test"]}),
            json!({"name": "gate", "command": ["just", "sweep"]}),
        ];
        offered.into_iter().filter(|_| session.offered).collect()
    };
    test_log::captured_by(layer, || {
        for (session, job) in sessions.iter().zip(1i64..) {
            let input = json!({
                "may_run": [{"name": "gate", "command": ["just", "gate"]}],
                "may_start": jobs(session),
            });
            store
                .execute(
                    "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at, build)
                     VALUES (?1, ?2, 1, ?1, 'session', ?3, 0, ?4)",
                    rusqlite::params![
                        job,
                        session.unit,
                        input.to_string(),
                        session.build.map(build)
                    ],
                )
                .unwrap();
            store
                .execute(
                    "UPDATE effect SET result = ?2, ended_at = 1 WHERE id = ?1",
                    rusqlite::params![job, json!({"said": "silent", "job": job}).to_string()],
                )
                .unwrap();
            tracing::info!(
                name: "tools.offered", unit = session.unit, attempt = 1, effect = job,
                kind = "session", tools = %json!(["start_job", "run_check"]), "tools.offered"
            );
            let shell = session
                .commands
                .iter()
                .map(|command| (String::from("Bash"), json!({"command": command})));
            let starts = session
                .starts
                .iter()
                .map(|name| (lane::served_name("start_job"), json!({"name": name})));
            let stream: Vec<String> = shell
                .chain(starts)
                .map(|(tool, input)| {
                    json!({"type": "assistant", "message": {"content": [
                        {"type": "tool_use", "name": tool, "input": input}
                    ]}})
                    .to_string()
                })
                .collect();
            let transcript = lane::parse_stream_json(&stream.join("\n"));
            for _ in 0..=usize::from(session.logged_twice) {
                lane::log_session_ended(&lane::SessionEnded {
                    unit: tracker::UnitId(session.unit),
                    attempt: 1,
                    effect: job,
                    job: jobs::JobId(job),
                    workspace: Path::new("/w"),
                    submit_command: &[],
                    said: &lane::Said::Silent,
                    transcript: &transcript,
                });
            }
        }
    });
    drop(guard);
    let log = rusqlite::Connection::open(wf::log_path(state.path())).unwrap();
    for (session, job) in sessions.iter().zip(1i64..) {
        log.execute(
            "UPDATE event SET at = ?1 * 1000000
             WHERE coalesce(json_extract(fields, '$.job'), json_extract(fields, '$.effect')) = ?2",
            rusqlite::params![session.at, job],
        )
        .unwrap();
        if session.calls_lost {
            log.execute(
                "DELETE FROM event WHERE name = 'session.tool'
                 AND json_extract(fields, '$.job') = ?1 AND json_extract(fields, '$.n') = 0",
                [job],
            )
            .unwrap();
        }
    }
    state
}

fn name_of_the_detour() -> String {
    let state = state_with(&[ran(0).detoured(), ran(1).detoured()]);
    let calls = StateLog::open(state.path())
        .unwrap()
        .calls(None, &[])
        .unwrap();
    let found = friction(&calls);
    found
        .friction
        .iter()
        .find(|friction| friction.title == DETOUR)
        .unwrap_or_else(|| panic!("no {DETOUR} in {found:#?}"))
        .name
        .clone()
}

fn periods() -> Sides {
    let period = |from: i64, to: i64| {
        let at = |second| jiff::Timestamp::from_second(second).unwrap();
        format!("{}..{}", at(from), at(to)).parse().unwrap()
    };
    Sides::Periods {
        before: period(0, SPLIT),
        after: period(SPLIT, 2 * SPLIT),
    }
}

fn builds(before: &str, after: &str) -> Sides {
    Sides::Builds {
        before: before.to_owned(),
        after: after.to_owned(),
    }
}

fn asked(sides: Sides, tool: Option<&str>) -> Asked {
    Asked {
        friction: name_of_the_detour().parse().unwrap(),
        sides,
        tool: tool.map(|tool| tool.parse().unwrap()),
        min_sessions: 8,
    }
}

fn compare(sessions: &[Ran], asked: &Asked) -> anyhow::Result<Comparison> {
    let state = state_with(sessions);
    StateLog::open(state.path()).unwrap().compare(asked, &[])
}

fn counts(side: &Side) -> (usize, usize, usize) {
    (side.sessions, side.coverage.sessions_judged, side.units)
}

#[test]
fn a_detour_six_of_ten_took_and_none_of_nine_after_is_gone_and_its_job_used() {
    let mut sessions = side(0, 10, 6);
    sessions.extend(side(SPLIT, 9, 0).into_iter().zip(0..).map(|(session, n)| {
        let starts = if n < 7 { vec!["test"] } else { vec![] };
        Ran {
            offered: true,
            starts,
            ..session
        }
    }));
    let found = compare(&sessions, &asked(periods(), Some("test"))).unwrap();
    assert_eq!(
        (counts(&found.before), counts(&found.after)),
        ((6, 10, 4), (0, 9, 0))
    );
    assert_eq!(found.change.verdict, Verdict::Gone);
    let tool = found.tool.as_ref().unwrap();
    assert_eq!(
        (tool.kind, tool.verdict),
        (OfferKind::Job, ToolVerdict::Used)
    );
    let called = |side: &Side| {
        let tool = side.tool.as_ref().unwrap();
        (tool.sessions_called, tool.sessions_offered)
    };
    assert_eq!(
        (called(&found.before), called(&found.after)),
        ((0, 0), (7, 9))
    );
    assert_eq!(
        found.human(),
        format!(
            "{DETOUR} ({})
before, 1970-01-01T00:00:00Z to 1970-01-01T00:16:40Z:
  sessions with it: 6 of 10 judged, units: 4
  sessions examined: 10, judged: 10, not judged: 0
  job test: called in 0 of 0 sessions offered it
after, 1970-01-01T00:16:40Z to 1970-01-01T00:33:20Z:
  sessions with it: 0 of 9 judged, units: 0
  sessions examined: 9, judged: 9, not judged: 0
  job test: called in 7 of 9 sessions offered it
verdict: gone (chance of so few after if nothing had changed: 0.8%)
job test: used",
            found.name
        )
    );
}

#[test]
fn state_lookups_are_compared_by_the_name_of_their_detour() {
    let looks = |from: i64, command: &'static str| -> Vec<Ran> {
        side(from, 9, 0)
            .into_iter()
            .map(|session| Ran {
                commands: vec![command],
                ..session
            })
            .collect()
    };
    let sessions = [
        looks(0, "git fetch; git log; git status"),
        looks(SPLIT, "git log -S name -- file"),
    ]
    .concat();
    let asked = Asked {
        friction: "detour:state-lookup".parse().unwrap(),
        ..asked(periods(), None)
    };
    let found = compare(&sessions, &asked).unwrap();
    assert_eq!(
        (counts(&found.before), counts(&found.after)),
        ((9, 9, 4), (0, 9, 0))
    );
    assert_eq!(found.change.verdict, Verdict::Gone);
}

#[test]
fn none_of_three_after_is_too_few_sessions_to_say_and_never_gone() {
    let sessions = [side(0, 3, 1), side(SPLIT, 3, 0)].concat();
    let found = compare(&sessions, &asked(periods(), None)).unwrap();
    assert_eq!(
        (counts(&found.before), counts(&found.after)),
        ((1, 3, 1), (0, 3, 0))
    );
    assert_eq!(found.change.verdict, Verdict::TooFewSessionsToSay);
    assert!(
        found.human().contains("verdict: too few sessions to say"),
        "{}",
        found.human()
    );
}

#[test]
fn either_side_alone_can_have_too_few_sessions() {
    for (before, after, verdict) in [
        (7, 8, Verdict::TooFewSessionsToSay),
        (8, 7, Verdict::TooFewSessionsToSay),
        (8, 8, Verdict::NotSeenSinceButCouldBeChance),
    ] {
        let sessions = [side(0, before, 1), side(SPLIT, after, 0)].concat();
        let found = compare(&sessions, &asked(periods(), None)).unwrap();
        assert_eq!(
            found.change.verdict, verdict,
            "{before} before and {after} after"
        );
    }
}

#[test]
fn a_session_not_judged_or_logged_twice_adds_nothing_to_the_minimum() {
    let lost = |session: Ran| Ran {
        calls_lost: true,
        ..session
    };
    let twice = |session: Ran| Ran {
        logged_twice: true,
        ..session
    };
    for filler in [lost(ran(SPLIT + 50)), twice(ran(SPLIT + 50))] {
        let mut sessions = [side(0, 8, 1), side(SPLIT, 6, 0)].concat();
        sessions.push(filler.clone());
        let found = compare(&sessions, &asked(periods(), None)).unwrap();
        assert_eq!(found.after.coverage.sessions_examined, 7, "{filler:?}");
        assert_eq!(
            found.after.coverage.sessions_judged,
            if filler.calls_lost { 6 } else { 7 }
        );
        assert_eq!(
            found.change.verdict,
            Verdict::TooFewSessionsToSay,
            "Count judged sessions, each once, toward the minimum: {filler:?}"
        );
    }
}

#[test]
fn a_single_call_after_is_still_there_and_an_offered_job_nobody_called_is_not_used() {
    let mut sessions = [side(0, 8, 8), side(SPLIT, 8, 1)].concat();
    for session in &mut sessions {
        session.offered = true;
    }
    sessions[0].starts = vec!["test"];
    let found = compare(&sessions, &asked(periods(), Some("job:test"))).unwrap();
    assert_eq!(counts(&found.after), (1, 8, 1));
    assert_eq!(found.change.verdict, Verdict::StillThereButClearlyRarer);
    assert_eq!(
        found.tool.unwrap().verdict,
        ToolVerdict::NotUsed,
        "A call before the change is no use of the tool after it"
    );
}

#[test]
fn a_session_belongs_to_the_build_of_its_step_even_where_two_builds_interleave() {
    let mut sessions: Vec<Ran> = (0..20)
        .map(|n| {
            if n % 2 == 0 {
                ran(n).detoured().on(OLD)
            } else {
                ran(n).on(NEW)
            }
        })
        .collect();
    sessions.push(ran(30).detoured());
    let found = compare(&sessions, &asked(builds(OLD, "bbbb"), None)).unwrap();
    assert_eq!(
        (counts(&found.before), counts(&found.after)),
        ((10, 10, 1), (0, 10, 0)),
        "Take the build from the session's own step, not from when it ran"
    );
    assert_eq!(found.change.verdict, Verdict::Gone);
    assert_eq!(found.sessions_of_unknown_build, Some(1));
    let written = serde_json::to_value(&found).unwrap();
    assert_eq!(written["after"]["build"], json!(build(NEW)));
    assert_eq!(written["verdict"], json!("gone"));
    let human = found.human();
    assert!(
        human.contains("after, wf build bbbbbbbbbbbb:")
            && human.contains("on neither side, wf build unknown: 1 session"),
        "{human}"
    );
}

#[test]
fn a_session_that_ended_as_the_first_period_ends_counts_only_in_the_second() {
    let sessions = [side(0, 8, 1), vec![ran(SPLIT).detoured()]].concat();
    let found = compare(&sessions, &asked(periods(), None)).unwrap();
    assert_eq!(
        (counts(&found.before), counts(&found.after)),
        ((1, 8, 1), (1, 1, 1))
    );
}

#[test]
fn a_friction_no_session_before_had_is_never_called_gone() {
    let mut sessions = [side(0, 8, 0), side(SPLIT, 8, 0)].concat();
    sessions.push(ran(3 * SPLIT).detoured());
    let found = compare(&sessions, &asked(periods(), None)).unwrap();
    assert_eq!(found.change.verdict, Verdict::NotSeenSinceButCouldBeChance);
    let human = found.human();
    assert!(
        human.contains("no judged session before had it either"),
        "{human}"
    );
}

#[test]
fn a_rare_friction_not_seen_since_names_the_clean_sessions_still_needed() {
    let sessions = [side(0, 40, 2), side(SPLIT, 8, 0)].concat();
    let found = compare(&sessions, &asked(periods(), None)).unwrap();
    let written = serde_json::to_value(&found).unwrap();
    assert_eq!(
        (&written["verdict"], &written["clean_sessions_still_needed"]),
        (&json!("not_seen_since_but_could_be_chance"), &json!(130))
    );
    let human = found.human();
    assert!(
        human.contains("could be chance: 130 more clean sessions would settle it"),
        "{human}"
    );
}

#[test]
fn what_the_log_cannot_compare_is_refused_with_what_to_write_instead() {
    let offered = |session: Ran| Ran {
        offered: true,
        ..session
    };
    let sessions = [
        offered(ran(0).detoured().on(OLD)),
        ran(1).on(NEW),
        ran(2).on("bc"),
    ];
    let clean = [ran(0), ran(1)];
    let Sides::Periods { before, after } = periods() else {
        panic!("periods");
    };
    let backwards = Sides::Periods {
        before: after,
        after: before,
    };
    for (sessions, asked, why) in [
        (
            &sessions[..],
            asked(backwards, None),
            "must end before the second starts",
        ),
        (
            &sessions,
            asked(builds(OLD, "aaaa"), None),
            "name two builds",
        ),
        (&sessions, asked(builds(OLD, "b"), None), "give more digits"),
        (
            &sessions,
            asked(builds(OLD, "cc"), None),
            "the latest that did are bcbcbcbcbcbc, bbbbbbbbbbbb, aaaaaaaaaaaa",
        ),
        (
            &sessions,
            asked(periods(), Some("tset")),
            "check, job or tool named tset",
        ),
        (
            &sessions,
            asked(periods(), Some("tool:test")),
            "a tool named test",
        ),
        (
            &sessions,
            asked(periods(), Some("gate")),
            "--tool check:gate or --tool job:gate",
        ),
        (
            &clean,
            asked(periods(), None),
            "friction list shows every name",
        ),
    ] {
        let said = format!("{:#}", compare(sessions, &asked).unwrap_err());
        assert!(said.contains(why), "{said}");
    }
}
