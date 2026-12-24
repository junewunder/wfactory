#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use experiments::{
    Arm, Ending, Event, Id, New, Outcome, Records, Trial, Trials, Usage, UsageCount, Verdict,
    Worker,
};
use serde_json::{Map, Value, json};

type Change = fn(&mut Trial);

struct World {
    dir: tempfile::TempDir,
    records: Records,
    trials: Trials,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        World {
            records: Records::of_checkout(&dir.path().join("checkout")),
            trials: Trials::of_state_dir(&dir.path().join("state")),
            dir,
        }
    }

    fn experiment(&self, name: &str, events: &[Event]) -> Id {
        let new = New {
            name: name.to_owned(),
            question: String::from("Does it help?"),
            goal: "#12".parse().unwrap(),
            parent: None,
            targets: None,
        };
        let mut record = self.records.create(&new).unwrap();
        record.baseline = Some(String::from("no reminder"));
        record.change = Some(String::from("one reminding sentence"));
        record.session_budget = Some(12.try_into().unwrap());
        record.stop_rule = Some(String::from("stop after two failures"));
        for event in events {
            if *event == Event::Close {
                record.outcome = Some(Outcome::Refuted);
                record.learned = vec![String::from("it did not help")];
                record.uncertain = Some(String::from("whether two help"));
                record.next = Some(String::from("try two"));
            }
            record = self.records.transition(record, *event).unwrap();
        }
        record.id()
    }

    fn appends(&self, trial: &Trial) -> PathBuf {
        self.trials.append(trial, &self.records).unwrap()
    }

    fn refuses(&self, trial: &Trial) -> String {
        let before = self.files();
        let refused = self.trials.append(trial, &self.records).unwrap_err();
        assert_eq!(self.files(), before, "{refused}");
        refused.to_string()
    }

    fn files(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut folders = vec![self.dir.path().join("state")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).into_iter().flatten() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path.clone());
                }
                found.push(path);
            }
        }
        found.sort();
        found
    }
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn trial(experiment: Option<Id>, repeat: u32) -> Trial {
    Trial {
        experiment,
        case: String::from("made-up-case"),
        case_fingerprint: Some(String::from("case-print")),
        arm: Arm {
            name: String::from("current"),
            fingerprint: String::from("arm-print"),
        },
        repeat: repeat.try_into().unwrap(),
        worker: Worker {
            name: String::from("made-up-worker"),
            model: Some(String::from("made-up-model")),
            settings: map(json!({"effort": "high"})),
            scripted: false,
        },
        factory_build: String::from("made-up-build"),
        sessions: vec![String::from("one"), String::from("two")],
        started: "2026-01-01T10:00:00.123456789Z".parse().unwrap(),
        ended: "2026-01-01T10:30:00Z".parse().unwrap(),
        waited_for_room_ms: None,
        ending: Ending {
            how: String::from("cant"),
            why: Some(String::from("made-up reason")),
        },
        verdict: Verdict::Fail,
        usage: Usage {
            input_tokens: Some(1200),
            cached_input_tokens: None,
            output_tokens: Some(90),
        },
        evidence: String::from("/made-up/evidence"),
        facts: map(json!({
            "reviews": 2,
            "imprecise unless floats round-trip": 25.566_724_764_472_546,
            "asked": false,
            "touched": ["a", null],
        })),
    }
}

#[test]
fn trials_read_back_equal_in_the_order_they_were_appended() {
    let world = World::new();
    let id = world.experiment("Made-up reminder", &[Event::Start]);
    let mut second = trial(Some(id), 2);
    second.case_fingerprint = None;
    second.verdict = Verdict::NoVerdict {
        reason: String::from("the check could not start"),
    };
    second.facts = Map::new();
    let mut third = trial(Some(id), 3);
    third.verdict = Verdict::Pass;
    let all = [trial(Some(id), 1), second, third];
    let paths: Vec<PathBuf> = all.iter().map(|trial| world.appends(trial)).collect();
    assert_eq!(world.trials.of_experiment(id).unwrap(), all);
    assert_eq!(world.trials.outside_any_experiment().unwrap(), []);
    assert!(paths.iter().all(|path| path.is_file()) && paths[0] != paths[1]);
}

#[test]
fn a_trial_outside_any_experiment_names_none_and_may_be_repeated() {
    let world = World::new();
    let outside = trial(None, 1);
    world.appends(&outside);
    world.appends(&outside);
    assert_eq!(
        world.trials.outside_any_experiment().unwrap(),
        [outside.clone(), outside]
    );
}

#[test]
fn each_session_counts_once_toward_its_experiment_and_trials_past_the_budget_are_kept() {
    let world = World::new();
    let id = world.experiment("Made-up reminder", &[Event::Start]);
    let record = world.records.read(id).unwrap();
    let count = || world.trials.session_count(&record).unwrap();
    let other = world.experiment("Made-up nudge", &[Event::Start]);
    world.appends(&trial(Some(other), 1));
    world.appends(&trial(None, 1));
    assert_eq!(count().sessions_left(), Some(12));

    let mut first = trial(Some(id), 1);
    first.sessions.push(String::from("three"));
    world.appends(&first);
    assert_eq!(count().used, 3, "count each session in one trial");
    assert_eq!(count().sessions_left(), Some(9));

    let mut second = trial(Some(id), 2);
    second.sessions = vec![String::from("three")];
    second.sessions.extend((4..=12).map(|id| id.to_string()));
    world.appends(&second);
    let full = count();
    assert_eq!(full.used, 12, "count a session shared by two trials once");
    assert_eq!(full.sessions_left(), Some(0));
    assert!(!full.over_budget());

    let mut extra = trial(Some(id), 3);
    extra.sessions = vec![String::from("thirteen")];
    world.appends(&extra);
    assert_eq!(
        world.trials.of_experiment(id).unwrap(),
        [first, second, extra]
    );
    let over = count();
    assert_eq!(over.used, 13);
    assert_eq!(over.sessions_left(), Some(0));
    assert!(over.over_budget());
}

#[test]
fn an_experiment_starts_trials_until_the_recorded_ones_used_its_budget() {
    let world = World::new();
    let id = world.experiment("Made-up reminder", &[Event::Start]);
    let record = world.records.read(id).unwrap();
    let mut spends = trial(Some(id), 1);
    spends.sessions = (1..=11).map(|id| id.to_string()).collect();
    world.appends(&spends);
    world
        .trials
        .starts_another(&record, &trial(Some(id), 3).slot())
        .unwrap();

    let mut last = trial(Some(id), 2);
    last.sessions = vec![String::from("twelve")];
    world.appends(&last);
    let refused = world
        .trials
        .starts_another(&record, &trial(Some(id), 3).slot())
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .starts_with("Made-up reminder (E-001) has used 12 of 12 sessions"),
        "{refused}"
    );
}

#[test]
fn summed_usage_counts_a_trial_that_reported_none_apart_from_one_that_reported_zero() {
    let mut zero = trial(None, 1);
    zero.usage = Usage {
        input_tokens: Some(0),
        cached_input_tokens: None,
        output_tokens: Some(0),
    };
    let mut unreported = trial(None, 2);
    unreported.usage = Usage::UNREPORTED;
    let count = UsageCount::of(&[trial(None, 3), zero, unreported.clone()]);
    assert_eq!((count.trials, count.trials_without_usage), (3, 1));
    assert_eq!(
        count.reported,
        Usage {
            input_tokens: Some(1200),
            cached_input_tokens: None,
            output_tokens: Some(90),
        }
    );
    assert!(UsageCount::of(&[unreported]).reported.is_unreported());
}

#[test]
fn an_open_experiment_without_a_budget_has_no_session_limit() {
    let world = World::new();
    let id = world.experiment("Made-up reminder", &[]);
    let record = world.records.read(id).unwrap();
    let count = world.trials.session_count(&record).unwrap();
    assert_eq!(count.sessions_left(), None);
    world
        .trials
        .starts_another(&record, &trial(Some(id), 3).slot())
        .unwrap();
    assert!(!count.over_budget());
}

#[test]
fn usage_not_reported_reads_back_unlike_a_reported_zero() {
    let world = World::new();
    let mut unreported = trial(None, 1);
    unreported.usage = Usage::UNREPORTED;
    let mut zero = trial(None, 1);
    zero.usage = Usage {
        input_tokens: Some(0),
        cached_input_tokens: Some(0),
        output_tokens: Some(0),
    };
    world.appends(&unreported);
    world.appends(&zero);
    let read = world.trials.outside_any_experiment().unwrap();
    assert!(read[0].usage.is_unreported());
    assert_eq!(read[0].usage.input_tokens, None);
    assert!(!read[1].usage.is_unreported());
    assert_eq!(read[1].usage.input_tokens, Some(0));
}

#[test]
fn an_experiment_that_is_unknown_or_not_running_takes_no_trial() {
    let world = World::new();
    let unknown: Id = "E-009".parse().unwrap();
    let refused = world.refuses(&trial(Some(unknown), 1));
    for part in ["E-009", "does not have", "experiment start"] {
        assert!(refused.contains(part), "{part}: {refused}");
    }
    let open = world.experiment("Made-up reminder", &[]);
    assert_eq!(
        world.refuses(&trial(Some(open), 1)),
        "Made-up reminder (E-001) is open, and only a running experiment takes trials: run experiment start E-001, then add the trial again"
    );
    let closed = world.experiment("Made-up nudge", &[Event::Start, Event::Close]);
    let refused = world.refuses(&trial(Some(closed), 1));
    assert!(
        refused.contains("is closed") && refused.contains("reopen it, run experiment start E-002"),
        "{refused}"
    );
}

#[test]
fn a_repeat_already_recorded_is_refused_naming_the_next_free_one() {
    let world = World::new();
    let id = world.experiment("Made-up reminder", &[Event::Start]);
    for repeat in [1, 2, 4] {
        world.appends(&trial(Some(id), repeat));
    }
    for (asked, free) in [(1, 3), (2, 3), (4, 5)] {
        let refused = world.refuses(&trial(Some(id), asked));
        assert!(
            refused.ends_with(&format!("the next free repeat is {free}")),
            "{refused}"
        );
    }
}

#[test]
fn another_case_arm_or_experiment_has_repeats_of_its_own() {
    let world = World::new();
    let id = world.experiment("Made-up reminder", &[Event::Start]);
    let first = trial(Some(id), 1);
    let changes: [Change; 2] = [
        |trial| trial.case.push('2'),
        |trial| trial.arm.name.push('2'),
    ];
    world.appends(&first);
    for change in changes {
        let mut other = first.clone();
        change(&mut other);
        world.appends(&other);
    }
    let mut elsewhere = trial(Some(world.experiment("Made-up nudge", &[Event::Start])), 1);
    elsewhere.arm.fingerprint.push('2');
    world.appends(&elsewhere);
    assert_eq!(world.trials.of_experiment(id).unwrap().len(), 3);
}

#[test]
fn the_first_trial_under_an_arm_name_fixes_its_fingerprint_however_many_follow() {
    let world = World::new();
    let id = world.experiment("Made-up reminder", &[Event::Start]);
    let first = trial(Some(id), 1);
    let edited = |repeat| {
        let mut edited = trial(Some(id), repeat);
        edited.case.push('2');
        edited.arm.fingerprint = String::from("edited-print");
        edited
    };
    let refuses_the_edited = |repeat| {
        let edited = edited(repeat);
        let refused = world.refuses(&edited);
        for part in [
            "Made-up reminder (E-001)",
            "arm current",
            "arm-print",
            "edited-print",
            "experiment new with --extends E-001",
            "held-out cases",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        let before_running = world.trials.takes(id, &edited.slot(), &world.records);
        assert_eq!(before_running.unwrap_err().to_string(), refused);
    };
    let path = world.appends(&first);
    refuses_the_edited(1);

    let slipped_in = path.with_file_name("ffffffff-slipped-in.json");
    std::fs::write(slipped_in, serde_json::to_vec(&edited(1)).unwrap()).unwrap();
    refuses_the_edited(2);
    world.appends(&trial(Some(id), 2));
    refuses_the_edited(3);
}

#[test]
fn an_edited_arm_outside_any_experiment_is_not_limited() {
    let world = World::new();
    world.appends(&trial(None, 1));
    let mut edited = trial(None, 1);
    edited.arm.fingerprint.push('2');
    world.appends(&edited);
    assert_eq!(world.trials.outside_any_experiment().unwrap().len(), 2);
}

#[test]
fn of_the_same_repeat_appended_at_once_only_one_is_recorded() {
    let world = World::new();
    let id = world.experiment("Made-up reminder", &[Event::Start]);
    let recorded = std::thread::scope(|scope| {
        let appends: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| world.trials.append(&trial(Some(id), 1), &world.records)))
            .collect();
        appends
            .into_iter()
            .map(|append| append.join().unwrap())
            .filter(Result::is_ok)
            .count()
    });
    assert_eq!(recorded, 1);
    assert_eq!(world.trials.of_experiment(id).unwrap().len(), 1);
}

#[test]
fn a_blank_field_a_no_verdict_without_a_reason_and_times_out_of_order_are_refused() {
    let world = World::new();
    let changes: [(Change, &str); 6] = [
        (|trial| trial.case.clear(), "case is blank"),
        (
            |trial| trial.arm.fingerprint.clear(),
            "arm's fingerprint is blank",
        ),
        (|trial| trial.sessions[1].clear(), "session id is blank"),
        (
            |trial| trial.evidence = String::from(" "),
            "evidence is blank",
        ),
        (
            |trial| {
                trial.verdict = Verdict::NoVerdict {
                    reason: String::from(" "),
                }
            },
            "gives no reason",
        ),
        (
            |trial| std::mem::swap(&mut trial.started, &mut trial.ended),
            "before it started",
        ),
    ];
    for (change, says) in changes {
        let mut wrong = trial(None, 1);
        change(&mut wrong);
        let refused = world.refuses(&wrong);
        assert!(refused.contains(says), "{says}: {refused}");
    }
}

#[test]
fn a_file_that_is_no_trial_record_is_named() {
    let world = World::new();
    let path = world.appends(&trial(None, 1));
    std::fs::write(&path, "{}").unwrap();
    let refused = world
        .trials
        .outside_any_experiment()
        .unwrap_err()
        .to_string();
    assert!(refused.contains(path.to_str().unwrap()), "{refused}");
}
