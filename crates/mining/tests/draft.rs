#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use mining::{FrictionName, StateLog, friction_and_the_everyday};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

const WORK_TREE: &str = "/w/t1";
const HOME: &str = "/home/quillon";
const QUOTED: &str = "Tell Quillon about Vexley";
const MADE_UP: &str = "zq81-token-of-nobody";

struct Ran {
    unit: i64,
    calls: Vec<(String, Value)>,
}

fn ran(unit: i64, calls: Vec<(String, Value)>) -> Ran {
    Ran { unit, calls }
}

fn bash(command: &str) -> (String, Value) {
    (String::from("Bash"), json!({"command": command}))
}

fn asks_for_check(name: &str) -> (String, Value) {
    (
        lane::served_name(lane::RUN_CHECK_TOOL),
        json!({"check": name}),
    )
}

fn logged(titles: &[&str], sessions: &[Ran]) -> (tempfile::TempDir, StateLog) {
    let state = tempfile::tempdir().unwrap();
    for title in titles {
        wf::add_unit(state.path(), title, "", "fix").unwrap();
    }
    let store = Connection::open(state.path().join(wf::DATABASE_FILE)).unwrap();
    let offer = json!({
        "may_run": [{"name": "gate", "command": ["just", "gate"]}],
        "may_start": [{"name": "focused", "command": ["cargo", "test"]}],
    });
    let (layer, guard) = logdb::open(
        &wf::log_path(state.path()),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    test_log::captured_by(layer, || {
        for (effect, Ran { unit, calls }) in (1..).zip(sessions) {
            store
                .execute(
                    "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at)
                     VALUES (?1, ?2, 1, ?1, 'session', ?3, 0)",
                    params![effect, unit, offer.to_string()],
                )
                .unwrap();
            store
                .execute(
                    "UPDATE effect SET result = ?1, ended_at = 1 WHERE id = ?2",
                    params![json!({"job": effect}).to_string(), effect],
                )
                .unwrap();
            let transcript: Vec<String> = calls
                .iter()
                .map(|(tool, input)| {
                    json!({"type": "assistant", "message": {"content": [
                        {"type": "tool_use", "name": tool, "input": input}
                    ]}})
                    .to_string()
                })
                .collect();
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(*unit),
                attempt: 1,
                effect,
                job: jobs::JobId(effect),
                workspace: Path::new(WORK_TREE),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(&transcript.join("\n")),
            });
        }
    });
    drop(guard);
    Connection::open(wf::log_path(state.path()))
        .unwrap()
        .execute(
            "UPDATE event SET at = json_extract(fields, '$.job') * 60000000
             WHERE json_extract(fields, '$.job') IS NOT NULL",
            [],
        )
        .unwrap();
    let log = StateLog::open(state.path()).unwrap();
    (state, log)
}

fn name_of(log: &StateLog, title: &str) -> FrictionName {
    let listed = friction_and_the_everyday(&log.calls(None, &[]).unwrap());
    let found = listed.friction.iter().find(|found| found.title == title);
    let found = found.unwrap_or_else(|| panic!("no friction titled {title} in {listed:#?}"));
    found.name.parse().unwrap()
}

fn private_cat() -> (String, Value) {
    bash(&format!("cat src/lib.rs {HOME}/ledger.md; echo '{QUOTED}'"))
}

fn sessions_with_a_private_cat() -> Vec<Ran> {
    vec![
        ran(1, vec![bash("git status"), private_cat(), private_cat()]),
        ran(1, vec![private_cat()]),
        ran(2, vec![bash("cd src && ls"), bash("cat lib.rs main.rs")]),
        ran(3, vec![bash("cat src/other.rs")]),
        ran(3, vec![bash("git status")]),
    ]
}

const TITLES: [&str; 3] = [
    "Fix the login",
    "Move `/home/quillon/ledger.md` to ~/ledger",
    "Say and/or in the /help text",
];

#[test]
fn a_draft_holds_the_counts_the_period_the_units_and_a_done_when_in_public_words() {
    let (_state, log) = logged(&TITLES, &sessions_with_a_private_cat());
    let name = name_of(&log, "cat <path>");
    let draft = log.draft(&name, 4).unwrap();
    let name = name.as_str();
    let period = "1970-01-01T00:01:00Z..1970-01-01T00:05:01Z";
    assert_eq!(
        draft.text(),
        format!(
            "# Sessions run the same shell command by hand ({name})

4 of 5 judged sessions run the same shell command by hand, with 5 such calls in 3 units. The period is {period}, by when a session ended.

The units:

- Fix the login (unit 1)
- Move `[path]` to [path] (unit 2)
- Say and/or in the /help text (unit 3)

Example calls, with only what may be made public:

```text
Bash cat src/lib.rs <outside>; echo <str>
Bash cat src/lib.rs <outside>; echo <str>
Bash cat src/lib.rs src/main.rs
```

**Where**

- tool: `Bash`
- paths in more than one example: `src/lib.rs`

**Done when**

- `friction compare {name} --before {period} --after FROM..TO --min-sessions 5 --sessions lanes`, with the period since the change as FROM..TO, gives the verdict \"gone\": no session had it, over at least 5 judged sessions, so many that it would be unlikely had nothing changed.
- **REPLACE THIS LINE:** say what someone can see or run that shows the work is done, and what fails without it.
"
        )
    );
    assert_eq!((draft.sessions(), draft.units()), (4, 3));
}

#[test]
fn no_absolute_path_and_no_quoted_text_of_a_call_is_in_any_draft() {
    let mut sessions = sessions_with_a_private_cat();
    let read = |path: &str| (String::from("Read"), json!({"file_path": path}));
    let private_file = format!("{HOME}/ledger.md");
    for ran in &mut sessions {
        ran.calls.extend([
            read(&private_file),
            bash(&format!("python3 -c 'print(\"{QUOTED}\")'")),
            bash(&format!("sleep 5; cat {WORK_TREE}/jobs/1.out")),
            asks_for_check(MADE_UP),
        ]);
    }
    let (_state, log) = logged(&TITLES, &sessions);
    let listed = friction_and_the_everyday(&log.calls(None, &[]).unwrap()).friction;
    let titles: Vec<&str> = listed.iter().map(|found| found.title.as_str()).collect();
    for expected in [
        private_file.as_str(),
        "cat <path>",
        &format!("run_check {MADE_UP}"),
    ] {
        assert!(titles.contains(&expected), "{expected} not in {titles:?}");
    }
    for found in &listed {
        let text = log.draft(&found.name.parse().unwrap(), 1).unwrap().text();
        for hidden in [HOME, WORK_TREE, "quillon", "Quillon", "Vexley", MADE_UP] {
            assert!(!text.contains(hidden), "{hidden} is in {text}");
        }
    }
}

#[test]
fn a_draft_names_the_offered_check_and_job_that_the_calls_ran_by_hand_or_asked_for() {
    let (_state, log) = logged(
        &TITLES,
        &[
            ran(1, vec![bash("just gate"), bash("cargo test -p lane")]),
            ran(2, vec![bash("just gate"), asks_for_check("gate")]),
            ran(3, vec![asks_for_check("gate"), asks_for_check(MADE_UP)]),
        ],
    );
    let places = |name: &FrictionName| {
        let text = log.draft(name, 1).unwrap().text();
        let (_, after) = text.split_once("**Where**\n\n").unwrap();
        let (places, _) = after.split_once("\n\n**Done when**").unwrap();
        places.to_owned()
    };
    assert_eq!(
        places(&"detour:offered-command-in-shell".parse().unwrap()),
        "- check: `gate`\n- job: `focused`\n- tool: `Bash`"
    );
    assert_eq!(
        places(&name_of(&log, "run_check gate")),
        "- check: `gate`\n- tool: `mcp__wf__run_check`"
    );
}

#[test]
fn the_comparison_a_draft_asks_for_judges_as_many_sessions_before_the_change() {
    let (_state, log) = logged(&TITLES, &sessions_with_a_private_cat());
    let name = name_of(&log, "cat <path>");
    let text = log.draft(&name, 1).unwrap().text();
    let after_flag = |flag: &str| {
        let (_, rest) = text.split_once(flag).unwrap();
        rest.trim_start()
            .split([' ', '`'])
            .next()
            .unwrap()
            .to_owned()
    };
    let min_sessions: usize = after_flag("--min-sessions").parse().unwrap();
    let compared = log
        .compare(
            &mining::Asked {
                friction: name,
                sides: mining::Sides::Periods {
                    before: after_flag("--before").parse().unwrap(),
                    after: "2000-01-01..2000-01-02".parse().unwrap(),
                },
                tool: None,
                min_sessions,
            },
            &[],
        )
        .unwrap();
    assert_eq!(compared.before.coverage.sessions_judged, min_sessions);
    assert_eq!(compared.before.sessions, 4);
}

#[test]
fn the_clean_sessions_a_draft_asks_for_are_just_enough_for_the_comparison_to_say_gone() {
    let before = || {
        (0..8).map(|n| {
            let command = if n < 2 { "just check" } else { "git status" };
            ran(1, vec![bash(command)])
        })
    };
    let (_state, log) = logged(&TITLES, &before().collect::<Vec<_>>());
    let name = name_of(&log, "just check");
    let text = log.draft(&name, 1).unwrap().text();
    assert!(text.contains("over at least 26 judged sessions"), "{text}");
    let verdict_after = |clean: usize| {
        let after = (0..clean).map(|_| ran(1, vec![bash("git status")]));
        let (_state, log) = logged(&TITLES, &before().chain(after).collect::<Vec<_>>());
        let sides = mining::Sides::Periods {
            before: "1970-01-01T00:01:00Z..1970-01-01T00:08:01Z"
                .parse()
                .unwrap(),
            after: "1970-01-01T00:08:01Z..2000-01-02".parse().unwrap(),
        };
        let asked = mining::Asked {
            friction: name.clone(),
            sides,
            tool: None,
            min_sessions: 8,
        };
        log.compare(&asked, &[]).unwrap().change.verdict
    };
    assert_eq!(
        (verdict_after(25), verdict_after(26)),
        (
            mining::Verdict::NotSeenSinceButCouldBeChance,
            mining::Verdict::Gone
        )
    );
}

#[test]
fn a_friction_below_the_minimum_or_in_no_session_is_refused() {
    let (_state, log) = logged(&TITLES, &sessions_with_a_private_cat());
    let name = name_of(&log, "cat <path>");
    let refused = log.draft(&name, 5).unwrap_err().to_string();
    assert!(
        refused.contains("was seen in 4 sessions, below the minimum of 5"),
        "{refused}"
    );
    let unknown = log
        .draft(&"command:00000000".parse().unwrap(), 1)
        .unwrap_err()
        .to_string();
    assert!(unknown.contains("no session has the friction"), "{unknown}");
}
