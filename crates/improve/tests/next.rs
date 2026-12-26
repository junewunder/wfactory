#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ops::Range;
use std::path::Path;
use std::process::Command;

use facts::OpenedTranscripts;
use improve::{Answer, Answers, CostBefore, Here, Issues, Looked, Next, Refused, Upkeep, next};
use jiff::Timestamp;
use jiff::civil::{Date, date};
use machines::improvement::{Event, State};
use mining::{Cost, CountedIn, HadIt, NamedCommand, Offered, Past, Picked, StateLog};
use serde_json::{Value, json};
use wf::guard::{Advice, CommandLine, Example, Examples, Guard};

const SLOW: &str = "quillonctl rebuild ledger";
const CHEAP: &str = "vextool status";
const TODAY: Date = date(2026, 3, 2);
const DAY_OF_THE_NO: Date = date(2026, 2, 20);
const THE_DAY_BEFORE: &str = "2026-03-01";
const BEFORE_THE_NO: &str = "2026-02-10";
const MIN: usize = 5;

struct OnGithub(Vec<String>);

impl Issues for OnGithub {
    fn open_one_that_names(&self, name: &str) -> Option<String> {
        self.0
            .iter()
            .any(|body| body.contains(name))
            .then(|| String::from("the open issue \"Make it quick\" (#7)"))
    }

    fn not_read(&self) -> Option<String> {
        None
    }
}

struct World {
    folder: tempfile::TempDir,
    past: Past,
    found: Vec<OpenedTranscripts>,
}

type Ran<'a> = (&'a str, i64, &'a str);

fn session(state: &Path, name: &str, ran: &[Ran<'_>]) -> OpenedTranscripts {
    let mut lines = Vec::new();
    for (n, (command, seconds, day)) in ran.iter().enumerate() {
        let id = format!("{name}-{n}");
        let began: Timestamp = format!("{day}T00:00:00Z").parse().unwrap();
        let ended = began + jiff::SignedDuration::from_secs(*seconds);
        let line = |kind: &str, at: Timestamp, content: Value| {
            json!({
                "type": kind, "uuid": format!("{id}-{kind}"), "sessionId": name,
                "timestamp": at.to_string(), "isSidechain": false, "entrypoint": "cli", "cwd": "/w",
                "message": {"model": "a-model", "content": [content]},
            })
            .to_string()
        };
        let asked =
            json!({"type": "tool_use", "id": id, "name": "Bash", "input": {"command": command}});
        let answered = json!({"type": "tool_result", "tool_use_id": id, "content": "done"});
        lines.push(line("assistant", began, asked));
        lines.push(line("user", ended, answered));
    }
    let own = state.join(format!("{name}.jsonl"));
    std::fs::write(&own, lines.join("\n") + "\n").unwrap();
    OpenedTranscripts {
        session: name.to_owned(),
        own,
        of_its_subagents: Vec::new(),
    }
}

fn past_since(state: &Path, found: &[OpenedTranscripts], since: Timestamp) -> Past {
    let calls = StateLog::open(state)
        .unwrap()
        .calls_picked(Picked::Both, found, Some(since.as_microsecond()), &[])
        .unwrap();
    Past::of_calls(calls, since)
}

fn sql(state: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(state.join(wf::DATABASE_FILE)).unwrap()
}

fn step(state: &Path, of: (i64, i64, &str), kind: &str, input: &Value, result: &Value) {
    let ended: Timestamp = format!("{}T00:00:00Z", of.2).parse().unwrap();
    let store = sql(state);
    store
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, ?2, ?3, ?4, 0)",
            rusqlite::params![of.0, of.1, kind, input.to_string()],
        )
        .unwrap();
    store
        .execute(
            "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
            rusqlite::params![
                result.to_string(),
                ended.as_millisecond(),
                store.last_insert_rowid()
            ],
        )
        .unwrap();
}

fn lane_session(state: &Path, job: i64, check: &NamedCommand, calls: usize) {
    let offered = json!({
        "may_run": [{"name": check.name, "command": check.command}], "may_start": [],
    });
    let ended = json!({"said": "silent", "job": job});
    step(state, (1, job, THE_DAY_BEFORE), "session", &offered, &ended);
    let call = json!({"type": "assistant", "message": {"content": [{
        "type": "tool_use", "name": lane::served_name(lane::RUN_CHECK_TOOL),
        "input": {"check": check.name},
    }]}});
    lane::log_session_ended(&lane::SessionEnded {
        unit: tracker::UnitId(1),
        attempt: 1,
        effect: job,
        job: jobs::JobId(job),
        workspace: Path::new("/w"),
        submit_command: &[],
        said: &lane::Said::Silent,
        transcript: &lane::parse_stream_json(&format!("{call}\n").repeat(calls)),
    });
}

fn empty_input(state: &Path, unit: i64, seqs: Range<i64>, day: &str) {
    let ended = json!({"gathered": "content", "content": "[]"});
    for seq in seqs {
        step(
            state,
            (unit, seq, day),
            "gather",
            &json!({"name": "ledger"}),
            &ended,
        );
    }
}

fn git(folder: &Path, args: &[&str]) {
    let ran = Command::new("git").args(args).current_dir(folder).output();
    assert!(ran.unwrap().status.success());
}

impl World {
    fn of(ran: &[(usize, &str, i64)]) -> World {
        let ran: Vec<_> = ran
            .iter()
            .map(|(sessions, command, seconds)| (*sessions, *command, *seconds, THE_DAY_BEFORE))
            .collect();
        World::on_days(&ran, |_| {})
    }

    fn on_days(ran: &[(usize, &str, i64, &str)], and: impl FnOnce(&Path)) -> World {
        let ran: Vec<_> = ran
            .iter()
            .map(|(sessions, command, seconds, day)| (*sessions, vec![(*command, *seconds, *day)]))
            .collect();
        World::of_sessions(&ran, and)
    }

    fn of_sessions(ran: &[(usize, Vec<Ran<'_>>)], and: impl FnOnce(&Path)) -> World {
        let folder = tempfile::tempdir().unwrap();
        let state = folder.path();
        git(state, &["init", "-q"]);
        wf::add_unit(state, "one", "", "fix").unwrap();
        let (layer, guard) = logdb::open(&wf::log_path(state), String::from("fixture"), |error| {
            panic!("{error}")
        })
        .unwrap();
        test_log::captured_by(layer, || and(state));
        drop(guard);
        let mut found = Vec::new();
        for (at, (sessions, calls)) in ran.iter().enumerate() {
            for n in 0..*sessions {
                found.push(session(state, &format!("s{at}-{n}"), calls));
            }
        }
        let past = past_since(state, &found, Timestamp::UNIX_EPOCH);
        World {
            folder,
            past,
            found,
        }
    }

    fn before(&self) -> CostBefore<'_> {
        CostBefore::new(|since| Ok(past_since(self.root(), &self.found, since)))
    }

    fn cost_of(&self, title: &str) -> Cost {
        let patterns = self.past.costliest_first().unwrap();
        let found = patterns.iter().find(|pattern| pattern.title == title);
        let titles: Vec<&str> = patterns.iter().map(|one| one.title.as_str()).collect();
        found
            .unwrap_or_else(|| panic!("no {title} in {titles:#?}"))
            .cost
    }

    fn root(&self) -> &Path {
        self.folder.path()
    }

    fn next_with<'n, 'g>(
        &'n self,
        here: impl FnOnce(&mut Here<'g>),
        issues: &'g OnGithub,
    ) -> Next<'n> {
        let mut found = Here {
            guards: &[],
            offered: Offered {
                checks: Vec::new(),
                jobs: Vec::new(),
                inputs: Vec::new(),
            },
            guides: guides::in_checkout(self.root()).unwrap().guides,
            root: self.root().to_path_buf(),
            units: Vec::new(),
            issues,
        };
        here(&mut found);
        let answers = Answers::read(self.root()).unwrap();
        next(&self.past, &found, &answers, MIN, TODAY, &self.before()).unwrap()
    }

    fn next(&self) -> Next<'_> {
        self.next_with(|_| {}, &OnGithub(Vec::new()))
    }

    fn answered(&self, id: &str, answer: Answer) {
        let mut answers = Answers::read(self.root()).unwrap();
        answers
            .take(id, answer, self.root(), &self.before())
            .unwrap();
    }
}

fn shown<'n>(found: &'n Next<'_>) -> Option<&'n str> {
    let suggestion = found.suggestion.as_ref()?;
    Some(&suggestion.pattern.title)
}

fn id_of(found: &Next<'_>) -> String {
    found.suggestion.as_ref().unwrap().pattern.id()
}

fn cost_of(found: &Next<'_>) -> Cost {
    found.suggestion.as_ref().unwrap().pattern.cost
}

fn no(cost: Cost) -> Answer {
    Answer {
        why: Some(String::from("It is slow on purpose.")),
        ..Answer::of(Event::Decline, DAY_OF_THE_NO, cost)
    }
}

fn covered_by(found: &Next<'_>) -> Vec<String> {
    found
        .passed_over
        .iter()
        .map(|passed| passed.covered_by.clone())
        .collect()
}

#[test]
fn ten_sessions_at_five_minutes_each_come_before_thirty_at_one_cheap_call() {
    let world = World::of(&[(30, CHEAP, 1), (10, SLOW, 300)]);
    let found = world.next();
    let title = shown(&found).unwrap();
    assert!(title.starts_with("quillonctl"), "{title}");
    let cost = cost_of(&found);
    assert_eq!((cost.seen_in, cost.calls), (10, 10));
    assert_eq!(cost.waited_seconds, 3000);
}

#[test]
fn a_no_holds_while_the_cost_grows_a_little_and_ends_with_its_reason_once_it_doubled() {
    let world = World::of(&[(10, SLOW, 300)]);
    let found = world.next();
    let (id, now) = (id_of(&found), cost_of(&found));
    world.answered(
        &id,
        no(Cost {
            waited_seconds: 2000,
            seen_in: 6,
            calls: 6,
            ..now
        }),
    );
    let after = world.next();
    assert_eq!(shown(&after), None);
    assert_eq!(after.answered.declined, 1);
    assert!(after.in_words(28, MIN).starts_with("Nothing is worth"));

    std::fs::remove_file(Answers::path(world.root())).unwrap();
    world.answered(
        &id,
        no(Cost {
            waited_seconds: 1500,
            calls: 5,
            ..now
        }),
    );
    let after = world.next();
    assert_eq!(id_of(&after), id);
    assert!(
        after
            .in_words(28, MIN)
            .contains("because: It is slow on purpose."),
        "{}",
        after.in_words(28, MIN)
    );
    world.answered(&id, no(now));
    let answers = Answers::read(world.root()).unwrap();
    assert_eq!(
        answers
            .standing(&id, &now, TODAY, &world.before())
            .unwrap()
            .state,
        State::Declined
    );
    assert_eq!(shown(&world.next()), None);
}

#[test]
fn one_put_off_comes_back_on_its_day_and_one_accepted_never_by_itself() {
    let world = World::of(&[(10, SLOW, 300)]);
    let found = world.next();
    let (id, cost) = (id_of(&found), cost_of(&found));
    let put_off = Answer {
        answer: Event::PutOff,
        why: None,
        until: Some(TODAY.tomorrow().unwrap()),
        ..no(cost)
    };
    world.answered(&id, put_off);
    assert_eq!(world.next().answered.later, 1);
    let mut answers = Answers::read(world.root()).unwrap();
    let state = |answers: &Answers, on: Date, cost: &Cost| {
        let standing = answers.standing(&id, cost, on, &world.before()).unwrap();
        standing.state
    };
    assert_eq!(state(&answers, TODAY, &cost), State::Later);
    let tomorrow = TODAY.tomorrow().unwrap();
    assert_eq!(state(&answers, tomorrow, &cost), State::Open);

    let accepted = Answer {
        answer: Event::Accept,
        why: None,
        ..no(cost)
    };
    answers
        .take(&id, accepted.clone(), world.root(), &world.before())
        .unwrap();
    let ten_times = Cost {
        waited_seconds: 10 * cost.waited_seconds,
        ..cost
    };
    assert_eq!(state(&answers, tomorrow, &ten_times), State::Accepted);
    let again = answers
        .take(&id, accepted, world.root(), &world.before())
        .unwrap_err();
    assert!(again.downcast_ref::<Refused>().is_some(), "{again:#}");
}

#[test]
fn a_guard_check_guide_or_open_issue_that_covers_a_pattern_is_named_and_the_next_one_shown() {
    let world = World::of(&[(10, SLOW, 300), (30, CHEAP, 20)]);
    let none = OnGithub(Vec::new());
    let id = id_of(&world.next());
    let is_passed_over = |found: Next<'_>, by: &str| {
        assert_eq!(covered_by(&found), [by]);
        assert_eq!(found.passed_over[0].id, id);
        assert!(shown(&found).unwrap().starts_with("vextool"));
        assert!(found.in_words(28, MIN).contains(by));
    };

    let guards = [Guard {
        name: String::from("no-rebuild"),
        stops: wf::guard::Pattern::Runs(vec![CommandLine::new("quillonctl", &["rebuild"])]),
        answer: wf::guard::Answer::Refuse,
        advice: Advice {
            reason: String::from("It is slow."),
            instead: String::from("Wait."),
        },
        examples: Examples {
            stopped: vec![Example::runs(SLOW)],
            let_through: vec![Example::runs(CHEAP)],
        },
        looks_again: None,
        follows_commands: None,
        after_the_call: None,
        at_git: None,
    }];
    is_passed_over(
        world.next_with(|here| here.guards = &guards, &none),
        "the guard no-rebuild",
    );

    let checks = vec![NamedCommand {
        name: String::from("rebuilds"),
        command: SLOW.split(' ').map(String::from).collect(),
    }];
    is_passed_over(
        world.next_with(|here| here.offered.checks = checks, &none),
        "the check rebuilds",
    );

    is_passed_over(
        world.next_with(|_| {}, &OnGithub(vec![format!("{id} is slow")])),
        "the open issue \"Make it quick\" (#7)",
    );

    let guides = world.root().join("guides");
    std::fs::create_dir(&guides).unwrap();
    std::fs::write(
        guides.join("rebuilding.md"),
        "+++\ncue = \"This runs a rebuild.\"\ncommands = [\"quillonctl rebuild\"]\n+++\n\nWait for it.\n",
    )
    .unwrap();
    git(world.root(), &["add", "guides"]);
    is_passed_over(world.next(), "the guide rebuilding");
}

#[test]
fn with_nothing_that_cost_enough_in_enough_sessions_it_says_so() {
    let world = World::of(&[(4, SLOW, 300), (5, CHEAP, 1)]);
    let found = world.next();
    assert_eq!(shown(&found), None);
    let said = found.in_words(28, MIN);
    assert!(
        said.starts_with("Nothing is worth suggesting now"),
        "{said}"
    );
    assert_eq!(found.json()["suggestion"], Value::Null);
}

#[test]
fn answers_that_cannot_follow_each_other_are_refused_with_the_file_to_mend() {
    let world = World::of(&[(10, SLOW, 300)]);
    let found = world.next();
    let (id, cost) = (id_of(&found), cost_of(&found));
    world.answered(&id, no(cost));
    let path = Answers::path(world.root());
    let text = std::fs::read_to_string(&path).unwrap();
    let twice = text
        .rsplit_once("\n\n[[")
        .map(|(_, one)| format!("[[{one}"));
    std::fs::write(&path, format!("{text}\n{}", twice.unwrap())).unwrap();
    let said = format!("{:#}", Answers::read(world.root()).unwrap_err());
    assert!(
        said.contains("improvements.toml") && said.contains(&id),
        "{said}"
    );
}

#[test]
fn a_no_from_another_machine_holds_until_the_cost_on_this_one_has_doubled_too() {
    let had_lost = (5, SLOW, 300, BEFORE_THE_NO);
    let elsewhere = |cost: Cost| {
        no(Cost {
            waited_seconds: 600,
            calls: 2,
            ..cost
        })
    };
    let world = World::on_days(&[had_lost], |_| {});
    let found = world.next();
    let (id, cost) = (id_of(&found), cost_of(&found));
    world.answered(&id, elsewhere(cost));
    let after = world.next();
    assert_eq!(shown(&after), None);
    assert_eq!(after.answered.declined, 1);

    let world = World::on_days(&[had_lost, (5, SLOW, 300, THE_DAY_BEFORE)], |_| {});
    world.answered(&id, elsewhere(cost));
    let after = world.next();
    assert_eq!(id_of(&after), id);
    let said = after.in_words(28, MIN);
    assert!(
        said.contains("It cost about 25m 50s then, and at least twice that now."),
        "{said}"
    );
}

#[test]
fn a_no_from_another_machine_counts_what_was_lost_by_then_in_sessions_that_went_on() {
    let after_the_no = |began, command, seconds| {
        let world = World::of_sessions(
            &[(
                5,
                vec![(SLOW, 300, began), (command, seconds, THE_DAY_BEFORE)],
            )],
            |_| {},
        );
        let found = world.next();
        assert!(shown(&found).unwrap().starts_with("quillonctl"));
        let (id, cost) = (id_of(&found), cost_of(&found));
        let kept = Cost {
            waited_seconds: 600,
            calls: 2,
            ..cost
        };
        world.answered(&id, no(kept));
        world
    };

    for began in [BEFORE_THE_NO, "2026-01-05"] {
        let world = after_the_no(began, CHEAP, 1);
        let found = world.next();
        assert_eq!(shown(&found), None, "{began}");
        assert_eq!(found.answered.declined, 1);
    }

    let said = after_the_no(BEFORE_THE_NO, SLOW, 300)
        .next()
        .in_words(28, MIN);
    assert!(
        said.contains("It cost about 25m 50s then, and at least twice that now."),
        "{said}"
    );
}

#[test]
fn a_no_counts_what_units_had_lost_by_then() {
    for (more, comes_back) in [(1, false), (6, true)] {
        let world = World::on_days(&[], |state| {
            for unit in 1..=6 {
                if unit > 1 {
                    wf::add_unit(state, &format!("unit {unit}"), "", "fix").unwrap();
                }
                empty_input(state, unit, 0..6, BEFORE_THE_NO);
                empty_input(state, unit, 6..6 + more, THE_DAY_BEFORE);
            }
        });
        let found = world.next();
        let kept = Cost {
            calls: 10,
            ..cost_of(&found)
        };
        world.answered(&id_of(&found), no(kept));
        let after = world.next();
        assert_eq!(after.suggestion.is_some(), comes_back, "{more}");
        if comes_back {
            let said = after.in_words(28, MIN);
            assert!(said.contains("It cost about 6m then"), "{said}");
        }
    }
}

#[test]
fn a_reason_is_still_shown_once_what_came_back_was_put_off() {
    let world = World::of(&[(10, SLOW, 300)]);
    let found = world.next();
    let (id, cost) = (id_of(&found), cost_of(&found));
    world.answered(
        &id,
        no(Cost {
            waited_seconds: 600,
            calls: 2,
            ..cost
        }),
    );
    world.answered(
        &id,
        Answer {
            until: Some(TODAY),
            ..Answer::of(Event::PutOff, TODAY.yesterday().unwrap(), cost)
        },
    );
    let after = world.next();
    let said = after.in_words(28, MIN);
    for part in [
        "It was declined on 2026-02-20, because: It is slow on purpose.",
        "It was put off on 2026-03-01, until 2026-03-02.",
    ] {
        assert!(said.contains(part), "no {part:?} in {said}");
    }
    let suggestion = &after.json()["suggestion"];
    assert_eq!(suggestion["earlier"]["answer"], "put_off");
    assert_eq!(suggestion["declined"]["why"], "It is slow on purpose.");
}

#[test]
fn a_wait_counts_only_for_what_ran_alone_besides_everyday_commands() {
    let both = format!("{SLOW} && {CHEAP}");
    let after_a_read = format!("cat notes.md; {SLOW}");
    let world = World::of(&[(10, &both, 300), (10, &after_a_read, 300)]);
    let cheap = world.cost_of(CHEAP);
    assert_eq!((cheap.waited_seconds, cheap.calls_not_timed), (0, 10));
    let read = world.cost_of("notes.md");
    assert_eq!((read.waited_seconds, read.calls_not_timed), (0, 10));

    let found = world.next();
    assert!(shown(&found).unwrap().starts_with("quillonctl"));
    let slow = cost_of(&found);
    assert_eq!((slow.waited_seconds, slow.calls_not_timed), (3000, 10));
    let said = found.in_words(28, MIN);
    assert!(said.contains("in 10 of them is not known"), "{said}");
    world.answered(&id_of(&found), no(slow));
    assert_eq!(shown(&world.next()), None);

    for (command, title, waited) in [
        ("cat notes.md", "notes.md", 300),
        ("cat notes.md plan.md", "notes.md", 0),
        (
            "cd /w && vextool status 2>&1 | tail -n 5",
            "vextool status 2>&1 | tail -n <n>",
            300,
        ),
        ("sleep 290; vextool status", CHEAP, 0),
        (
            "vextool status \"$(quillonctl rebuild ledger)\"",
            "vextool status <str>",
            0,
        ),
        ("python3 -c 'import sqlite3'; vextool status", CHEAP, 0),
        (
            "python3 -c 'import sqlite3'",
            "a script that queries SQLite",
            300,
        ),
    ] {
        let cost = World::of(&[(1, command, 300)]).cost_of(title);
        assert_eq!(cost.waited_seconds, waited, "{command}");
    }
}

#[test]
fn a_check_only_lanes_are_offered_covers_who_asks_for_it_and_who_types_its_command() {
    let check = NamedCommand {
        name: String::from("rebuilds"),
        command: SLOW.split(' ').map(String::from).collect(),
    };
    let world = World::on_days(&[(10, SLOW, 300, THE_DAY_BEFORE)], |state| {
        for job in 0..10 {
            lane_session(state, 100 + job, &check, 3);
        }
    });
    let found = world.next();
    assert_eq!(shown(&found), None);
    assert_eq!(covered_by(&found), ["the check rebuilds"; 2]);
    let ids: Vec<&str> = found
        .passed_over
        .iter()
        .map(|one| one.id.as_str())
        .collect();
    assert!(
        ids[0].starts_with("command:") && ids[1].starts_with("request:"),
        "{ids:?}"
    );
}

#[test]
fn an_issue_or_unit_that_names_the_id_or_the_name_of_an_empty_input_covers_it() {
    let world = World::on_days(&[], |state| {
        for unit in 1..=6 {
            if unit > 1 {
                wf::add_unit(state, &format!("unit {unit}"), "", "fix").unwrap();
            }
            empty_input(state, unit, 0..6, THE_DAY_BEFORE);
        }
    });
    let found = world.next();
    let id = id_of(&found);
    let name = found.suggestion.as_ref().unwrap().pattern.name.clone();
    assert_ne!(id, name);
    for named in [&id, &name] {
        let issues = OnGithub(vec![format!("{named} is empty")]);
        let after = world.next_with(|_| {}, &issues);
        assert_eq!(
            covered_by(&after),
            ["the open issue \"Make it quick\" (#7)"]
        );
        assert_eq!(after.passed_over[0].id, id);
    }
    wf::add_unit(world.root(), &format!("Fill {id}"), "", "fix").unwrap();
    let path = world.root().join(wf::DATABASE_FILE);
    let mut store = store::Store::open(&path, uuid::Uuid::from_u128(1)).unwrap();
    let units = tracker::Tracker::new(&mut store).list(None).unwrap();
    let none = OnGithub(Vec::new());
    let after = world.next_with(|here| here.units = units, &none);
    assert!(covered_by(&after)[0].starts_with("the open unit "));
}

#[test]
fn a_piece_that_did_not_help_is_put_first_until_it_is_kept_or_gone() {
    let world = World::of(&[(10, SLOW, 300)]);
    let id = id_of(&world.next());
    let useless = |id: &str, verdict: Event, piece: &str| {
        std::fs::write(world.root().join(piece), "words").unwrap();
        let mut answers = Answers::read(world.root()).unwrap();
        let of = |answer| Answer::of(answer, DAY_OF_THE_NO, Cost::default());
        let looked = Looked {
            piece: piece.to_owned(),
            commit: String::from("abc"),
            in_use_since: DAY_OF_THE_NO,
            is_new_there: true,
            ran_with_it: 40,
            because: None,
            counted_in: CountedIn::Sessions,
            before: HadIt {
                sessions: 0,
                judged: 40,
            },
            after: HadIt {
                sessions: 0,
                judged: 40,
            },
            costs: Upkeep::default(),
        };
        let told = Answer {
            looked: Some(looked),
            ..of(verdict)
        };
        for answer in [of(Event::Accept), told] {
            answers
                .take(id, answer, world.root(), &world.before())
                .unwrap();
        }
    };
    useless("command:00000001", Event::FoundNoClearEffect, "one.md");
    useless("command:00000002", Event::FoundWorse, "two.md");
    useless("command:00000003", Event::FoundWorked, "three.md");
    let asked = || {
        let found = world.next();
        let id = found.to_take_out.as_ref().map(|one| one.id.clone());
        assert_eq!(found.suggestion.is_none(), id.is_some());
        id
    };
    assert_eq!(asked().as_deref(), Some("command:00000002"));
    std::fs::remove_file(world.root().join("two.md")).unwrap();
    assert_eq!(asked().as_deref(), Some("command:00000001"));
    let said = world.next().in_words(28, MIN);
    assert!(
        said.contains("0 of 40 sessions before it and 0 of 40 sessions with it"),
        "{said}"
    );
    world.answered(
        "command:00000001",
        Answer::of(Event::Keep, TODAY, Cost::default()),
    );
    assert_eq!(asked(), None);
    assert_eq!(id_of(&world.next()), id);
}
