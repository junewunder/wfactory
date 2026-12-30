use std::path::Path;
use std::process::ExitCode;
use std::sync::LazyLock;

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use store::Store;
use strum::IntoEnumIterator;
use test_services::{MadeOnce, Scripted};
use tracker::{
    Acting, Grantable, HandOff, LanderTakes, NewGoalLane, NewQuestion, OwnerAction, Runs, Tracker,
    UnitId, Up,
};

use super::Factory;
use super::run_changes::{go_on, grant, hold, resize};
use crate::cli::{FactoryCli, FactoryCommand};
use crate::commands::open_store;
use crate::output::Output;

const OVERSEER: &str = "overseer-2";
const WHY: &str = "network was down";
const PLANNED_FOR: &str = "2027-02-01T00:00:00Z";

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

struct Stands;

impl lane::Clock for Stands {
    fn now(&self) -> Timestamp {
        now()
    }

    fn awake(&self) -> SignedDuration {
        SignedDuration::ZERO
    }

    fn sleep(&self, _: SignedDuration) {
        panic!("up waited unasked");
    }
}

fn words(action: OwnerAction) -> &'static [&'static str] {
    match action {
        OwnerAction::Requeue => &["tracker", "requeue", "1"],
        OwnerAction::Note => &["tracker", "note", "1", "restarted the proxy"],
        OwnerAction::Edit => &["tracker", "edit", "1", "--body", "Say it twice."],
        OwnerAction::Tell => &["tracker", "tell", "1", "look at the parser"],
        OwnerAction::Park => &["tracker", "park", "1"],
        OwnerAction::Unpark => &["tracker", "unpark", "1"],
        OwnerAction::Recall => &["tracker", "recall", "1"],
        OwnerAction::Done => &["tracker", "done", "1", "--on-my-word"],
        OwnerAction::Drop => &["tracker", "drop", "1"],
        OwnerAction::Prioritize => &["tracker", "prioritize", "1", "5"],
        OwnerAction::Answer => &["tracker", "answer", "keep-api"],
        OwnerAction::Withdraw => &["tracker", "withdraw", "keep-api"],
        OwnerAction::Resize => &["resize", "1", "2", "3"],
        OwnerAction::Up => &["up", "--lanes", "4", "--until", "2027-02-01T00:00:00Z"],
        OwnerAction::MoveBack => &["up", "--back"],
        OwnerAction::Down => &["down"],
        OwnerAction::MergeHere => &["merge-here", "--from", "den"],
        OwnerAction::StopMerging => &["stop-merging"],
        OwnerAction::Hold => &["hold", "--for", "1h"],
        OwnerAction::GoOn => &["go-on"],
        OwnerAction::Restart => &["restart", "lane-1"],
        OwnerAction::RepairNote => &["repair-note", "7", "keep both names", "--send-back"],
        OwnerAction::StartGoalLane => &[
            "goal-lane",
            "start",
            "trim-tests",
            "--label",
            "slow",
            "--goal",
            "under 1475",
            "--reading",
            "1912",
        ],
        OwnerAction::SetLaneGoal => &["goal-lane", "goal", "trim-tests", "under 900"],
        OwnerAction::ReadLaneGoal => &["goal-lane", "reading", "trim-tests", "1475"],
        OwnerAction::EndGoalLane => &["goal-lane", "end", "trim-tests"],
        OwnerAction::Exempt => &["tracker", "exempt", "o/r#7"],
        OwnerAction::Unexempt => &["tracker", "unexempt", "o/r#7"],
        OwnerAction::PlanCommand => &["at", PLANNED_FOR, "--", "down", "--note", "quiet"],
        OwnerAction::CancelPlannedCommand => &["at", "cancel", "1"],
        OwnerAction::DismissPlannedCommand => &["at", "dismiss", "1"],
        OwnerAction::SetMachineLimit => &["machine", "set", "memory_reserve", "4G"],
        OwnerAction::UnsetMachineLimit => &["machine", "unset", "slots.heavy"],
        OwnerAction::SetSettings => &["settings", "set", "--model", "opus", "--effort", "low"],
        OwnerAction::ClearSettings => &["settings", "clear", "--unit", "1"],
    }
}

const NOTED_AT: &str = "https://github.test/o/r/pull/7#issuecomment-1";

fn gh_with_a_units_pull_request(dir: &Path) -> lane::Gh {
    let viewed = json!({
        "number": 7, "url": "https://github.test/o/r/pull/7", "state": "OPEN",
        "headRefName": format!("{}unit-1", tracker::BRANCH_PREFIX), "headRefOid": "c0ffee", "statusCheckRollup": [],
        "reviews": [], "isDraft": false, "isCrossRepository": false, "baseRefName": "main",
    });
    let program = dir.join("gh");
    os::write_program(
        &program,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  'pr view'*) echo '{viewed}' ;;\n  *body=*) echo '{NOTED_AT}' ;;\nesac\n"
        ),
    )
    .unwrap();
    lane::Gh {
        program,
        ..lane::Gh::on(Stands)
    }
}

fn with_options<'a>(words: &[&'a str], options: &[&'a str]) -> Vec<&'a str> {
    let end = words.iter().position(|word| *word == "--");
    let (before, after) = words.split_at(end.unwrap_or(words.len()));
    [before, options, after].concat()
}

const LIMITS: &str = "memory_reserve = \"3G\"\n[slots]\nheavy = 2\n";

fn machine_file(state_dir: &Path) -> std::path::PathBuf {
    state_dir.join("machine.toml")
}

fn stood(action: OwnerAction) -> Value {
    let unit =
        |state: &str| json!({"unit": 1, "title": "say hello", "state": state, "latest_note": null});
    let run = |lanes_after: u32, until_after: &str| {
        json!({
            "run": 1, "lanes_before": 2, "lanes_after": lanes_after,
            "until_before": "none", "until_after": until_after,
            "until_empty_before": false, "until_empty_after": false,
        })
    };
    let goal_lane = |before: Option<&str>, after: &str, reading: Option<f64>| {
        json!({
            "run": 1, "goal_lane": "trim-tests",
            "goal_before": before, "goal_after": after, "reading": reading,
        })
    };
    match action {
        OwnerAction::Requeue | OwnerAction::Done => {
            json!({"unit": 1, "title": "say hello", "state": "stuck", "latest_note": "no route"})
        }
        OwnerAction::Unpark => {
            json!({"unit": 1, "title": "say hello", "state": "parked", "latest_note": "later"})
        }
        OwnerAction::Recall => json!({
            "unit": 1, "title": "say hello", "state": "landing",
            "latest_note": "candidate 1 at c0ffee",
        }),
        OwnerAction::Note
        | OwnerAction::Edit
        | OwnerAction::Park
        | OwnerAction::Drop
        | OwnerAction::Prioritize => unit("queued"),
        OwnerAction::Tell => unit("claimed"),
        OwnerAction::Answer | OwnerAction::Withdraw => {
            json!({"question": 1, "title": "Keep the old API?"})
        }
        OwnerAction::Resize => run(3, "none"),
        OwnerAction::MoveBack | OwnerAction::MergeHere | OwnerAction::StopMerging => run(2, "none"),
        OwnerAction::Up => run(4, "2027-02-01T00:00:00Z"),
        OwnerAction::Down => run(2, &now().to_string()),
        OwnerAction::Hold => {
            let until = now() + SignedDuration::from_hours(1);
            json!({"run": 1, "hold_until_after": until.to_string()})
        }
        OwnerAction::GoOn => json!({"run": 1, "hold_until_before": "go-on"}),
        OwnerAction::Restart => json!({"run": 1, "restarted": "lane-1"}),
        OwnerAction::RepairNote => json!({
            "pull_request": 7, "head": "c0ffee", "comment": NOTED_AT,
            "repair_note": "keep both names", "sent_back": true,
        }),
        OwnerAction::StartGoalLane => goal_lane(None, "under 1475", Some(1912.0)),
        OwnerAction::SetLaneGoal => goal_lane(Some("under 1475"), "under 900", None),
        OwnerAction::ReadLaneGoal => goal_lane(Some("under 1475"), "under 1475", Some(1475.0)),
        OwnerAction::EndGoalLane => goal_lane(Some("under 1475"), "under 1475", None),
        OwnerAction::Exempt | OwnerAction::Unexempt => json!({"key": "github:o/r#7"}),
        OwnerAction::PlanCommand
        | OwnerAction::CancelPlannedCommand
        | OwnerAction::DismissPlannedCommand => json!({
            "planned_command": 1, "command": "down --note quiet", "planned_for": PLANNED_FOR,
        }),
        OwnerAction::SetMachineLimit => {
            json!({"limit": "memory_reserve", "limit_before": "3G", "limit_after": "4G"})
        }
        OwnerAction::UnsetMachineLimit => {
            json!({"limit": "slots.heavy", "limit_before": "2", "limit_after": null})
        }
        OwnerAction::SetSettings => json!({
            "run": 1, "settings_of": "run 1",
            "settings_after": "effort low, model of worker default opus",
        }),
        OwnerAction::ClearSettings => json!({
            "unit": 1, "settings_of": "unit 1", "settings_before": "effort high",
        }),
    }
}

fn prepare(state_dir: &Path, action: OwnerAction) {
    std::fs::write(machine_file(state_dir), LIMITS).unwrap();
    let mut store = open_store(state_dir, now()).unwrap();
    let up = Up {
        lanes: Some(2),
        ..Up::default()
    };
    let mut runs = Runs::new(&mut store);
    let run = runs.up(&up, now()).unwrap().run.id;
    if action == OwnerAction::Drop {
        runs.grant(run, Grantable::Drop, "clear the pile", now())
            .unwrap();
    }
    if matches!(
        action,
        OwnerAction::SetLaneGoal | OwnerAction::ReadLaneGoal | OwnerAction::EndGoalLane
    ) {
        let first = NewGoalLane {
            name: "trim-tests",
            label: "slow",
            kind: None,
            goal: "under 1475",
            reading: None,
        };
        runs.acting(&Acting::new("overseer-1", "a guess").unwrap())
            .start_goal_lane(&first, now())
            .unwrap();
    }
    if action == OwnerAction::GoOn {
        let acting = Acting::new("overseer-1", "a game").unwrap();
        lane::hold_by_hand(state_dir, run, &acting, None, now()).unwrap();
    }
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("say hello", "", "unit", now()).unwrap();
    let question = NewQuestion {
        title: "Keep the old API?",
        detail: "",
        name: Some("keep-api"),
        options: &[],
        default: None,
        asked_by: None,
        blocks: &[],
        default_after: None,
    };
    tracker.add_question(&question, now()).unwrap();
    let mut claim = || {
        let ttl = SignedDuration::from_mins(5);
        tracker.claim("lane-1", ttl, now()).unwrap().unwrap()
    };
    match action {
        OwnerAction::Requeue | OwnerAction::Done => {
            let attempt = claim().attempt;
            tracker.escalate(id, attempt, "no route", now()).unwrap();
        }
        OwnerAction::Unpark => {
            tracker.park(id, "later", now()).unwrap();
        }
        OwnerAction::Tell => {
            let attempt = claim().attempt;
            store
                .sql()
                .unwrap()
                .execute(
                    "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                     VALUES (?1, ?2, 0, 'session', '{}', 0)",
                    rusqlite::params![id.0, attempt],
                )
                .unwrap();
        }
        OwnerAction::Recall => {
            let attempt = claim().attempt;
            let hand_off = HandOff {
                commit: String::from("c0ffee"),
                base: String::from("ba5e"),
                checked: json!({}),
                checks: json!([]),
                scope: None,
            };
            tracker.hand_off(id, attempt, &hand_off, now()).unwrap();
            tracker
                .take(now(), None, &LanderTakes::Every)
                .unwrap()
                .unwrap();
        }
        OwnerAction::CancelPlannedCommand | OwnerAction::DismissPlannedCommand => {
            let words = ["down", "--note", "quiet"].map(String::from);
            let mut commands = tracker::PlannedCommands::new(&mut store);
            commands
                .plan(&words, PLANNED_FOR.parse().unwrap(), now())
                .unwrap();
            if action == OwnerAction::DismissPlannedCommand {
                let late = machines::planned_command::Event::TooLate;
                commands.end(1, late, "it was late", now()).unwrap();
            }
        }
        OwnerAction::ClearSettings => {
            let high = tracker::NewSetting {
                worker: None,
                value: tracker::SettingValue::Effort(tracker::Effort::High),
            };
            Runs::new(&mut store)
                .acting(&Acting::new("overseer-1", "a hard one").unwrap())
                .set(tracker::SetFor::Unit(id), &[high], now())
                .unwrap();
        }
        OwnerAction::MoveBack => {
            drop(store);
            super::move_back_tests::moves_to_this_build(state_dir);
        }
        OwnerAction::Unexempt => {
            tracker
                .acting(&Acting::new("overseer-1", "it mends the conflicts").unwrap())
                .exempt("github:o/r#7", now())
                .unwrap();
        }
        _ => {}
    }
}

fn execute(dir: &Path, words: &[&str]) -> anyhow::Result<()> {
    let cli = FactoryCli::read_by_the_command_built_once(["f"].iter().chain(words))?;
    let acting = cli.acting()?;
    let state_dir = dir.join("state");
    let out = Output::of(true);
    let os = Scripted::new();
    let factory = Factory::new("f").env("PATH", "/no-worker-here");
    let ended = match &cli.command {
        FactoryCommand::RepairNote {
            pull_request,
            text,
            send_back,
            ..
        } => Factory::new("f")
            .gh(gh_with_a_units_pull_request(dir))
            .repair_note(
                (*pull_request, text, *send_back),
                dir.to_owned(),
                &acting,
                out,
            )?,
        FactoryCommand::Up(args) if args.back => {
            factory.back_on(&os, dir.to_owned(), &acting, &state_dir, (&Stands, false))?;
            ExitCode::SUCCESS
        }
        FactoryCommand::Up(args) => {
            let exe = Path::new("/bin/f");
            factory.up_on(&os, (dir, exe), args, &acting, &state_dir, &Stands)?;
            ExitCode::SUCCESS
        }
        FactoryCommand::Down(args) => factory.down(&os, args, &acting, &state_dir, &now, out)?,
        FactoryCommand::Resize { run, from, to, .. } => {
            resize(*run, (*from, *to), &acting, &state_dir, &now, out)?
        }
        FactoryCommand::Hold(args) => hold(args, &acting, &state_dir, &now, out)?,
        FactoryCommand::GoOn { .. } => go_on(&acting, &state_dir, &now, out)?,
        FactoryCommand::StopMerging(args) => {
            factory.stop_merging(&os, args, &acting, &state_dir, now())?;
            ExitCode::SUCCESS
        }
        FactoryCommand::MergeHere(_) => {
            let mut store = open_store(&state_dir, now())?;
            Runs::new(&mut store)
                .acting(&acting)
                .keep_stack_lander(true, now())?;
            ExitCode::SUCCESS
        }
        FactoryCommand::Restart(args) => {
            let mut store = open_store(&state_dir, now())?;
            let run = Runs::new(&mut store).open_run()?.unwrap();
            let named = |name: &String| (tracker::lane_of_holder(name).unwrap(), name.clone());
            let lanes = args.names.iter().map(named).collect();
            Runs::new(&mut store)
                .acting(&acting)
                .restart(run.id, &lanes, now())?;
            ExitCode::SUCCESS
        }
        FactoryCommand::GoalLane(command) => {
            factory.goal_lane(command, &acting, &state_dir, &now, out)?
        }
        FactoryCommand::Settings(command) => {
            factory.session_settings(command, &acting, &state_dir, &now, out)?
        }
        FactoryCommand::At(args) => {
            let ground = super::at::Ground {
                os: &os,
                clock: &Stands,
                state_dir: &state_dir,
            };
            match (&args.command, &args.plan) {
                (Some(crate::cli::AtCommand::Cancel { id, .. }), _) => {
                    super::at::cancel(&ground, *id, &acting)?;
                }
                (Some(crate::cli::AtCommand::Dismiss { id, .. }), _) => {
                    super::at::dismiss(&ground, *id, &acting)?;
                }
                (_, Some(plan)) => {
                    factory.plan_command(&ground, plan, &acting, (Path::new("/bin/f"), dir))?;
                }
                _ => panic!("{args:?} is no operator command"),
            }
            ExitCode::SUCCESS
        }
        FactoryCommand::Grant(args) => grant(args, &acting, &state_dir, &now, out)?,
        FactoryCommand::Wf(command) => {
            let machine_file = machine_file(&state_dir);
            let knows = crate::commands::FactoryKnows {
                machine_file: Some(&machine_file),
                ..crate::commands::FactoryKnows::default()
            };
            crate::commands::execute(command, &state_dir, &now, 0, &knows, &acting, out)?
        }
        other => panic!("{other:?} is no operator command"),
    };
    assert_eq!(ended, ExitCode::SUCCESS);
    Ok(())
}

fn logged(dir: &Path, words: &[&str]) -> (anyhow::Result<()>, Vec<Value>) {
    logged_while(dir, || execute(dir, words))
}

fn logged_while<T>(dir: &Path, act: impl FnOnce() -> T) -> (T, Vec<Value>) {
    let log = dir.join("log.db");
    let (layer, guard) =
        logdb::open(&log, String::from("test"), |error| panic!("{error}")).unwrap();
    let ran = test_log::captured_by(layer, act);
    drop(guard);
    let filter = logdb::Filter {
        name: Some(String::from("owner.acted")),
        limit: 100,
        ..logdb::Filter::default()
    };
    let reader = logdb::Reader::open(&log, None).unwrap();
    let events = reader.events(&filter).unwrap();
    (ran, events.into_iter().map(|event| event.fields).collect())
}

fn everything(store: &mut Store, dir: &Path) -> String {
    let run = Runs::new(store).open_run().unwrap();
    let holds = lane::claim_holds(
        &dir.join("state"),
        run.as_ref(),
        now(),
        &jiff::tz::TimeZone::UTC,
    );
    let settings = Runs::new(store).settings().unwrap();
    let tracker = Tracker::new(store);
    format!(
        "{run:?} {holds:?} {settings:?} {:?} {:?} {}",
        tracker.show(UnitId(1)).unwrap(),
        tracker.questions().unwrap(),
        std::fs::read_to_string(machine_file(&dir.join("state"))).unwrap()
    )
}

fn prepared(action: OwnerAction) -> tempfile::TempDir {
    static PREPARED: LazyLock<Vec<MadeOnce>> =
        LazyLock::new(|| OwnerAction::iter().map(|_| MadeOnce::new()).collect());
    let dir = tempfile::tempdir().unwrap();
    let make = |dir: &Path| {
        std::fs::create_dir_all(dir.join("state")).unwrap();
        prepare(&dir.join("state"), action);
        if action == OwnerAction::RepairNote {
            is_its_own_origin(dir);
        }
    };
    if action == OwnerAction::MoveBack {
        make(dir.path());
    } else {
        let this = OwnerAction::iter().position(|each| each == action).unwrap();
        PREPARED[this].put_in(dir.path(), make).unwrap();
    }
    dir
}

fn is_its_own_origin(dir: &Path) {
    for args in [&["init", "-q"][..], &["remote", "add", "origin", "."]] {
        let ran = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(ran.success(), "git {args:?}");
    }
}

fn expected(action: OwnerAction, actor: &str, reason: &str) -> Value {
    let mut expected = stood(action);
    let fields = expected.as_object_mut().unwrap();
    fields.retain(|_, value| !value.is_null());
    fields.insert(String::from("actor"), json!(actor));
    fields.insert(String::from("action"), json!(action.to_string()));
    fields.insert(String::from("reason"), json!(reason));
    if action == OwnerAction::Drop && actor != tracker::OWNER_ACTOR {
        fields.insert(String::from("grant"), json!("drop"));
    }
    expected
}

fn without_message(mut event: Value) -> Value {
    event.as_object_mut().unwrap().remove("message");
    event
}

#[test]
fn every_owner_command_logs_one_event_with_who_acted_why_and_what_stood() {
    for action in OwnerAction::iter() {
        for actor in [OVERSEER, tracker::OWNER_ACTOR] {
            let dir = prepared(action);
            let mut options = vec!["--note", WHY];
            if actor != tracker::OWNER_ACTOR {
                options.extend(["--by", actor]);
            }
            let said = with_options(words(action), &options);
            let (ran, events) = logged(dir.path(), &said);
            ran.unwrap_or_else(|error| panic!("{said:?}: {error:#}"));
            let events: Vec<Value> = events.into_iter().map(without_message).collect();
            assert_eq!(events, [expected(action, actor, WHY)], "{said:?}");
        }
    }
}

#[test]
fn a_down_once_landed_logs_its_last_moment_and_a_dry_run_logs_nothing() {
    let at = "2100-01-01T00:00:00Z";
    for (options, latest) in [(&[][..], "none"), (&["--latest", at], at)] {
        let dir = prepared(OwnerAction::Down);
        let said = [&["down", "--once-landed", "--note", WHY], options].concat();
        let previewed = [&said[..], &["--dry-run"]].concat();
        let (ran, events) = logged(dir.path(), &previewed);
        ran.unwrap();
        assert!(events.is_empty(), "{events:?}");
        let (ran, events) = logged(dir.path(), &said);
        ran.unwrap();
        let [event] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(event["once_landed_after"], json!(latest));
        assert_eq!(event["until_after"], json!("none"));
    }
}

#[test]
fn every_owner_command_by_another_name_without_a_reason_names_note_and_changes_nothing() {
    for action in OwnerAction::iter() {
        let dir = prepared(action);
        let mut store = open_store(&dir.path().join("state"), now()).unwrap();
        let before = everything(&mut store, dir.path());
        let ((), events) = logged_while(dir.path(), || {
            for note in [&[][..], &["--note", ""], &["--note", "  "]] {
                let mut said = vec!["--by", OVERSEER];
                said.extend(with_options(words(action), note));
                let refused = execute(dir.path(), &said).unwrap_err().to_string();
                assert!(refused.contains("--note"), "{said:?}: {refused}");
                assert_eq!(everything(&mut store, dir.path()), before, "{said:?}");
            }
        });
        assert!(events.is_empty(), "{action}: {events:?}");
    }
}

#[test]
fn the_owner_still_needs_no_reason_where_none_was_asked_for() {
    for action in OwnerAction::iter() {
        if matches!(
            action,
            OwnerAction::Answer
                | OwnerAction::Withdraw
                | OwnerAction::StartGoalLane
                | OwnerAction::SetLaneGoal
                | OwnerAction::Exempt
                | OwnerAction::SetSettings
                | OwnerAction::ClearSettings
        ) {
            continue;
        }
        let dir = prepared(action);
        let (ran, events) = logged(dir.path(), words(action));
        ran.unwrap();
        assert_eq!(events.len(), 1, "{action}");
        assert_eq!(events[0]["actor"], "owner");
        assert_eq!(events[0]["reason"], "");
    }
}

#[test]
fn the_transition_names_who_acted_and_why() {
    let dir = prepared(OwnerAction::Requeue);
    execute(
        dir.path(),
        &["--by", OVERSEER, "tracker", "requeue", "1", "--note", WHY],
    )
    .unwrap();
    let mut store = open_store(&dir.path().join("state"), now()).unwrap();
    let (_, transitions) = Tracker::new(&mut store).show(UnitId(1)).unwrap();
    let last = transitions.last().unwrap();
    assert_eq!((last.actor.as_str(), last.note.as_str()), (OVERSEER, WHY));
}

#[test]
fn a_note_keeps_what_the_overseer_tried_separate_from_why() {
    let dir = prepared(OwnerAction::Note);
    let mut said = words(OwnerAction::Note).to_vec();
    said.extend(["--by", OVERSEER, "--note", WHY]);
    let (ran, events) = logged(dir.path(), &said);
    ran.unwrap();
    assert_eq!(events[0]["reason"], WHY);
    let mut store = open_store(&dir.path().join("state"), now()).unwrap();
    let (_, transitions) = Tracker::new(&mut store).show(UnitId(1)).unwrap();
    let last = transitions.last().unwrap();
    assert_eq!(
        (last.actor.as_str(), last.note.as_str()),
        (OVERSEER, "restarted the proxy")
    );
}

#[test]
fn a_command_that_records_no_actor_and_a_name_that_is_wfs_own_refuse_by() {
    let dir = prepared(OwnerAction::Park);
    let refused = |words: &[&str]| execute(dir.path(), words).unwrap_err().to_string();
    for words in [
        &["--by", OVERSEER, "tracker", "list"][..],
        &["--by", OVERSEER, "tracker", "show", "1"],
        &["--by", OVERSEER, "status"],
    ] {
        let refused = refused(words);
        assert!(refused.contains("without --by"), "{words:?}: {refused}");
    }
    for name in [
        "",
        "two words",
        "factory",
        "keeper",
        "lander.zelda",
        "lane-3",
    ] {
        let refused = refused(&["--by", name, "tracker", "park", "1", "--note", WHY]);
        assert!(refused.contains("cannot act for the operator"), "{refused}");
    }
}

#[test]
fn an_ungranted_up_is_refused_before_anything_moves_and_a_granted_one_names_its_grants() {
    let dir = prepared(OwnerAction::Up);
    execute(dir.path(), &["up", "--until", "2027-02-01T00:00:00Z"]).unwrap();
    let copies = dir.path().join("state/run");
    std::fs::remove_dir_all(&copies).unwrap();
    let mut store = open_store(&dir.path().join("state"), now()).unwrap();
    let before = everything(&mut store, dir.path());
    let up = |until: &'static str| {
        let by = ["--by", OVERSEER, "up", "--note", WHY, "--until", until];
        logged(dir.path(), &by)
    };
    for until in ["none", "2027-02-01T00:00:01Z"] {
        let (ran, events) = up(until);
        let refused = ran.unwrap_err().to_string();
        assert!(refused.contains("`grant 1 later-stop --note"), "{refused}");
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(everything(&mut store, dir.path()), before);
        assert!(!copies.exists());
    }
    drop(store);
    let (ran, events) = up("2027-01-31T00:00:00Z");
    ran.unwrap();
    assert_eq!(events[0].get("grant"), None);

    execute(dir.path(), &["grant", "1", "later-stop", "--note", "go on"]).unwrap();
    let (ran, events) = up("none");
    ran.unwrap();
    assert_eq!(events.last().unwrap()["grant"], "later-stop");
}

#[test]
fn the_operator_can_grant_and_set_guards_under_the_stored_name() {
    for command in [
        &["grant", "1", "drop", "--note", WHY][..],
        &["guards", "watch", "fold", "--why", WHY],
    ] {
        let cli =
            FactoryCli::try_parse_from(["f", "--by", "operator"].iter().chain(command)).unwrap();
        assert_eq!(cli.acting().unwrap(), Acting::new("owner", WHY).unwrap());
    }
}

#[test]
fn grant_is_refused_under_by_and_without_a_note_and_lists_alone() {
    let dir = prepared(OwnerAction::Park);
    let refused = |words: &[&str]| execute(dir.path(), words).unwrap_err().to_string();
    let by = refused(&["--by", OVERSEER, "grant", "1", "drop", "--note", WHY]);
    assert!(by.contains("only the operator grants"), "{by}");
    for (words, names) in [
        (&["grant"][..], "RUN"),
        (&["grant", "1"], "ACTION"),
        (&["grant", "1", "drop"], "--note"),
        (&["grant", "1", "park", "--note", WHY], "later-stop"),
        (&["grant", "1", "--list"], "--list"),
    ] {
        let refused = refused(words);
        assert!(refused.contains(names), "{words:?}: {refused}");
    }
    let grants = || {
        let mut store = open_store(&dir.path().join("state"), now()).unwrap();
        Runs::new(&mut store).grants().unwrap().len()
    };
    assert_eq!(grants(), 0);
    execute(dir.path(), &["grant", "1", "drop", "--note", WHY]).unwrap();
    assert_eq!(grants(), 1);
    execute(dir.path(), &["grant", "--list"]).unwrap();
}
