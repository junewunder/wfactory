#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use facts::OpenedTranscripts;
use improve::{Answer, Answers, Here, Issues, Next, Refused, next};
use jiff::Timestamp;
use jiff::civil::{Date, date};
use machines::improvement::{Event, State};
use mining::{Cost, NamedCommand, Offered, Past, Picked, StateLog};
use serde_json::json;
use wf::guard::{Advice, CommandLine, Example, Examples, Guard};

const SLOW: &str = "quillonctl rebuild ledger";
const CHEAP: &str = "vextool status";
const TODAY: Date = date(2026, 3, 2);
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
}

fn session(state: &Path, name: &str, command: &str, seconds: i64) -> OpenedTranscripts {
    let began: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    let ended = began + jiff::SignedDuration::from_secs(seconds);
    let line = |kind: &str, at: Timestamp, content: serde_json::Value| {
        json!({
            "type": kind, "uuid": format!("{name}-{kind}"), "sessionId": name,
            "timestamp": at.to_string(), "isSidechain": false, "entrypoint": "cli", "cwd": "/w",
            "message": {"model": "a-model", "content": [content]},
        })
        .to_string()
    };
    let asked =
        json!({"type": "tool_use", "id": name, "name": "Bash", "input": {"command": command}});
    let answered = json!({"type": "tool_result", "tool_use_id": name, "content": "done"});
    let own = state.join(format!("{name}.jsonl"));
    let lines = [
        line("assistant", began, asked),
        line("user", ended, answered),
    ];
    std::fs::write(&own, lines.join("\n") + "\n").unwrap();
    OpenedTranscripts {
        session: name.to_owned(),
        own,
        of_its_subagents: Vec::new(),
    }
}

fn git(folder: &Path, args: &[&str]) {
    let ran = Command::new("git").args(args).current_dir(folder).output();
    assert!(ran.unwrap().status.success());
}

impl World {
    fn of(ran: &[(usize, &str, i64)]) -> World {
        let folder = tempfile::tempdir().unwrap();
        let state = folder.path();
        git(state, &["init", "-q"]);
        wf::add_unit(state, "one", "", "fix").unwrap();
        let (layer, guard) = logdb::open(&wf::log_path(state), String::from("fixture"), |error| {
            panic!("{error}")
        })
        .unwrap();
        test_log::captured_by(layer, || {});
        drop(guard);
        let mut found = Vec::new();
        for (at, (sessions, command, seconds)) in ran.iter().enumerate() {
            for n in 0..*sessions {
                found.push(session(state, &format!("s{at}-{n}"), command, *seconds));
            }
        }
        let calls = StateLog::open(state)
            .unwrap()
            .calls_picked(Picked::Both, &found, None, &[])
            .unwrap();
        let past = Past::of_calls(calls, Timestamp::UNIX_EPOCH);
        World { folder, past }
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
        next(&self.past, &found, &answers, MIN, TODAY).unwrap()
    }

    fn next(&self) -> Next<'_> {
        self.next_with(|_| {}, &OnGithub(Vec::new()))
    }

    fn answered(&self, id: &str, answer: Answer) {
        let mut answers = Answers::read(self.root()).unwrap();
        answers.take(id, answer, self.root()).unwrap();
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
        answer: Event::Decline,
        on: TODAY,
        why: Some(String::from("It is slow on purpose.")),
        until: None,
        cost,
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
        answers.standing(&id, &now, TODAY).unwrap().state,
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
        let standing = answers.standing(&id, cost, on).unwrap();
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
    answers.take(&id, accepted.clone(), world.root()).unwrap();
    let ten_times = Cost {
        waited_seconds: 10 * cost.waited_seconds,
        ..cost
    };
    assert_eq!(state(&answers, tomorrow, &ten_times), State::Accepted);
    let again = answers.take(&id, accepted, world.root()).unwrap_err();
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
    assert_eq!(found.json()["suggestion"], serde_json::Value::Null);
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
