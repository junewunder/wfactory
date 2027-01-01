use std::io::Write;
use std::process::ExitCode;

use ::guards::default_branch::{self, HeldBranches};
use ::guards::generated::{Generated, GeneratedFiles, Made};
use ::guards::no_way_back::{self, NoWayBack};
use guides::{EveryGuide, ForUnits, Given, WithInstructions};
use together::{Notes, Session};
use wf::clap::{Arg, ArgMatches, Command};
use wf::first_look::{self, changed_before};
use wf::guard::{
    self, Advice, AfterTheCall, Asked, CommandLine, Example, Examples, Found, Guard, Pack, Pattern,
    WhatRan,
};
use wf::hook::{Answer, App, Event, Handler, Limits, Moment, Step};
use wf::last_look;
use wf::start::{LEFT, Says, Start, StartLine};
use wf::{
    CheckByEye, Cx, Factory, Hand, MustRunTests, On, OperatorCheck, Outcome, Run, RunCheck, Script,
    SignedDuration, Stop, Unit, Wait, WhatToLookAt, json,
};

pub const NOTHING_TO_WORK: &str = "this factory exists to test a factory's own commands and scheduled functions, and works no unit";
pub const MISSING: &str = "the planner's data is missing";
const NEEDS_THE_KEPT_COMMAND: &str = "uncommitted";

fn main() -> ExitCode {
    let interval = std::env::var("HOOK_INTERVAL_SECS")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(2);
    let factory = Factory::new("hook-factory")
        .built_from("examples/hook-factory/Cargo.toml", env!("CARGO_BIN_NAME"))
        .worker(Script {
            command: vec![String::from("true")],
        })
        .program("unit", works_nothing)
        .program("waits", waits_for_the_registry)
        .command(
            Command::new("count")
                .about("Count the units of one kind")
                .arg(Arg::new("kind").long("kind").default_value("unit")),
            count,
        )
        .command(
            Command::new("changed-before")
                .about("Say whether files were already changed when a session began")
                .arg(Arg::new("session").required(true))
                .arg(Arg::new("path").required(true).num_args(1..)),
            tell_changed_before,
        )
        .command(
            Command::new("note")
                .about("Show what is noted about a session")
                .arg(Arg::new("session").required(true)),
            show_note,
        )
        .command(
            Command::new("forget-note")
                .about("Delete what is noted about a session")
                .arg(Arg::new("session").required(true)),
            forget_note,
        )
        .every("fails", SignedDuration::from_hours(1), fails)
        .every("traced", SignedDuration::from_secs(interval), traced)
        .probe("registry-has", SignedDuration::from_mins(1), registry_has);
    let factory = match std::env::var("HOOK_HANDLERS") {
        Ok(names) => with_handlers(factory, &names),
        Err(_) => factory,
    };
    let factory = match std::env::var("HOOK_REFUSES_A_STOP_AT_MOST") {
        Ok(times) => factory.refuses_a_stop_at_most(times.parse().unwrap_or(1)),
        Err(_) => factory,
    };
    let factory = if std::env::var_os("HOOK_DROPS_WHAT_WF_HAS").is_some() {
        factory.drops_hook(wf::hook::WHAT_WF_ALREADY_HAS)
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_CHECKED_LINE").is_some() {
        ["types", "browser tests"]
            .map(check_of_the_checkout)
            .into_iter()
            .fold(factory, Factory::operator_check)
            .tells_the_person_what_was_checked()
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_LEFT_UNCHECKED").is_some() {
        factory
            .operator_check(check_covering("types", "src/**"))
            .operator_check(check_covering("pages", "docs/**"))
            .tells_a_session_what_it_left_unchecked()
    } else {
        factory
    };
    let factory = match (std::env::var_os("HOOK_BY_EYE"), page_look()) {
        (Some(_), Ok(look)) => factory
            .operator_check(check_covering("types", "src/**"))
            .check_by_eye(look),
        _ => factory,
    };
    let factory = if std::env::var_os("HOOK_PREPARES").is_some() {
        factory.prepare(|at| {
            at.copy(&["settings"])?;
            at.link(&["data"])
        })
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_REFUSES_UNCHECKED").is_some() {
        factory.refuses_commits_left_unchecked()
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_READS_WF_TOML").is_some() {
        factory.reads_wf_toml()
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_PROVES_NEW_TESTS").is_some() {
        factory.proves_new_tests()
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_HIDDEN_BY_A_PIPE").is_some() {
        factory
            .operator_check(OperatorCheck::from(RunCheck {
                command: ["cargo", "test"].map(String::from).to_vec(),
                ..check_of_the_checkout("tests")
            }))
            .tells_a_session_of_a_failure_a_pipe_hid()
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_MISSING_TOOLS").is_some() {
        factory
            .ground_rules("Fold by hand. Start a build with start_job.")
            .tells_the_person_when_tools_are_missing()
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_TOGETHER").is_some() {
        together::register(factory)
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_CHANGED_ELSEWHERE").is_some() {
        together::tells_of_changes_elsewhere(factory)
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_SAME_ISSUE").is_some() {
        together::register_same_issue(factory)
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_SHARED_FILES").is_some() {
        together::tells_of_shared_files(factory)
    } else {
        factory
    };
    let factory = recaps::register(factory);
    let factory = if std::env::var_os("HOOK_RECAPS").is_some() {
        recaps::register_pointed_at(recaps::register_hook(factory))
    } else {
        factory
    };
    let factory = match std::env::var("HOOK_AFTER_COMPACTION").as_deref() {
        Ok("few-words") => {
            recaps::register_after_compaction_within::<{ recaps::FEWEST_WORDS }>(factory)
        }
        Ok(_) => recaps::register_after_compaction(factory).tells_a_session_what_it_still_holds(),
        Err(_) => factory,
    };
    let factory = match std::env::var("HOOK_LEAVES").as_deref() {
        Ok("stashed") => recaps::tells_a_session_what_it_leaves::<StashesAlone>(factory),
        Ok(_) => recaps::tells_a_session_what_it_leaves::<recaps::EveryKind>(factory),
        Err(_) => factory,
    };
    let factory = match std::env::var("HOOK_GUIDES").as_deref() {
        Ok("one-for-units") => guides::register_for::<OneForUnits>(factory),
        Ok("stops-edits") => guides::register_for::<WithInstructions<StopsEdits>>(factory),
        Ok("limits-of-its-own") => guides::register_for::<WithInstructions<OfItsOwn>>(factory),
        Ok("with-instructions") => guides::register_for::<WithInstructions<EveryGuide>>(factory),
        Ok(_) => guides::register(factory),
        Err(_) => factory,
    };
    let factory = match (std::env::var("HOOK_WORKER"), std::env::var("HOOK_GUIDES")) {
        (Ok(worker), Ok(guides)) => factory
            .worker(Script {
                command: vec![worker],
            })
            .env("HOOK_GUIDES", &guides)
            .env("HOOK_LIMIT_MS", "60000"),
        _ => factory,
    };
    let factory = if std::env::var_os("HOOK_SCRIPTS").is_some() {
        ["folds", "lints"]
            .map(script_of_the_checkout)
            .into_iter()
            .fold(factory, Factory::operator_check)
            .operator_job(Run::from(&script_of_the_checkout("builds")))
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_CORRECTIONS").is_some() {
        guides::takes_corrections(factory)
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_QUESTIONS").is_some() {
        guides::answers_questions::<Handbook>(factory)
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_START_LINES").is_some() {
        START_LINES.into_iter().fold(factory, Factory::start_line)
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_LEFT").is_some() {
        factory.start_line(LEFT)
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_ISSUE_NEWS").is_some() {
        factory.tells_of_named_issues()
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_FETCHES").is_some() {
        factory
            .fetches_the_branch_every(SignedDuration::from_hours(1))
            .start_line(wf::start::DISTANCE)
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_GUARDS").is_some() {
        let factory = declared_guards().into_iter().fold(factory, Factory::guard);
        ::guards::tried::register(factory)
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_READY_GUARDS").is_some() {
        ::guards::all()
            .into_iter()
            .filter(|guard| guard.name != NEEDS_THE_KEPT_COMMAND)
            .fold(factory, Factory::guard)
    } else {
        factory
    };
    let factory = match std::env::var("HOOK_HARNESS_SOURCE") {
        Ok(path) => factory.guard(::guards::switch_off::harness_source(&[&path])),
        Err(_) => factory,
    };
    let factory = if std::env::var_os("HOOK_GENERATED_FILES").is_some() {
        factory.guard(::guards::generated::guard_for::<WrittenHere>())
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_HELD_BRANCHES").is_some() {
        factory.guard(default_branch::guard_for::<Releases>())
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_DEPLOYS").is_some() {
        factory.guard(no_way_back::guard_for::<Deploys>())
    } else {
        factory
    };
    let factory = match std::env::var("HOOK_PACKS") {
        Ok(packs) => with_packs(factory, &packs),
        Err(_) => factory,
    };
    let factory = match std::env::var("HOOK_DROPS_GUARD") {
        Ok(name) => factory.drops_guard(&name),
        Err(_) => factory,
    };
    let factory = match std::env::var("HOOK_SOFTENS_GUARD") {
        Ok(name) => factory.softens_guard(&name),
        Err(_) => factory,
    };
    let factory = match std::env::var("HOOK_WATCHES_GUARD") {
        Ok(name) => factory.watches_guard(&name),
        Err(_) => factory,
    };
    let factory = match std::env::var("HOOK_LIMIT_MS").map(|text| text.parse()) {
        Ok(Ok(millis)) => {
            let limit = SignedDuration::from_millis(millis);
            factory.hook_limits(Limits {
                session_starts: limit,
                prompt_sent: limit,
                before_tool: limit,
                after_tool: limit,
                stops: limit,
                session_ends: limit,
            })
        }
        _ => factory,
    };
    if std::env::var_os("HOOK_CLASH").is_some() {
        factory
            .command(Command::new("land").alias("lander"), count)
            .main(wf::revision!())
    } else if std::env::var_os("HOOK_NO_ABOUT").is_some() {
        let tally = Command::new("tally")
            .about("Count units")
            .subcommand(Command::new("open"));
        factory.command(tally, count).main(wf::revision!())
    } else {
        factory.main(wf::revision!())
    }
}

struct StashesAlone;

impl recaps::ToldOf for StashesAlone {
    const KINDS: &'static [recaps::Kind] = &[recaps::Kind::Stashed];
}

struct Deploys;

impl NoWayBack for Deploys {
    const COMMANDS: &'static [&'static str] = &["./deploy.sh prod"];
}

fn with_packs(factory: Factory, packs: &str) -> Factory {
    packs.split(',').fold(factory, |factory, pack| {
        let (name, guards) = pack.split_once('=').unwrap_or((pack, ""));
        factory.guard_pack(Pack {
            name: name.to_owned(),
            guards: declared_guards()
                .into_iter()
                .chain(::guards::all())
                .filter(|guard| guards.split('+').any(|named| named == guard.name))
                .collect(),
        })
    })
}

struct WrittenHere;

impl Generated for WrittenHere {
    const FILES: &'static [GeneratedFiles] = &[
        GeneratedFiles {
            glob: "schema/**/*.graphql.ts",
            made: Made::By {
                command: "npm run codegen",
            },
        },
        GeneratedFiles {
            glob: "out.generated.ts",
            made: Made::By {
                command: "cp gen.ts out.generated.ts",
            },
        },
        GeneratedFiles {
            glob: "docs/api/**",
            made: Made::From {
                source: "docs/api.toml",
            },
        },
    ];
}

struct Releases;

impl HeldBranches for Releases {
    const BESIDE_THE_DEFAULT: &'static [&'static str] = &["release/*"];
    const COMMITTED_DIRECTLY: &'static [&'static str] = &["docs/**"];
}

struct Handbook;

impl guides::Docs for Handbook {
    const FILES: &'static [&'static str] = &["handbook/**/*.md"];
}

struct OneForUnits;

impl ForUnits for OneForUnits {
    fn given_in(_: &Step, _: &Hand<'_, ()>) -> wf::anyhow::Result<Given> {
        Ok(Given::Only([String::from("top")].into()))
    }
}

struct StopsEdits;

impl ForUnits for StopsEdits {
    const MAY_STOP_EDITS: &'static [&'static str] = &["migrations"];

    fn given_in(_: &Step, _: &Hand<'_, ()>) -> wf::anyhow::Result<Given> {
        Ok(Given::Every)
    }
}

struct OfItsOwn;

impl ForUnits for OfItsOwn {
    const LIMITS: guides::Limits = guides::Limits {
        words_at_once: 5,
        words_in_a_conversation: 8,
    };

    fn given_in(_: &Step, _: &Hand<'_, ()>) -> wf::anyhow::Result<Given> {
        Ok(Given::Every)
    }
}

const START_LINES: [StartLine; 2] = [
    StartLine {
        name: "ready",
        rank: 2,
        says: ready,
    },
    StartLine {
        name: "stuck",
        rank: 1,
        says: stuck,
    },
];

fn ready(_: &Start) -> wf::anyhow::Result<Says> {
    Ok(Says::InTheFirstLine(String::from("Ready.")))
}

fn stuck(_: &Start) -> wf::anyhow::Result<Says> {
    std::thread::sleep(std::time::Duration::from_mins(1));
    Ok(Says::Nothing)
}

const HANDLERS: &[(&str, Handler)] = &[
    ("looks-first", first_look::HANDLER),
    ("looks-last", last_look::HANDLER),
    ("greets", Handler::WithoutStore(greets)),
    ("breaks", Handler::WithoutStore(breaks)),
    ("guards", Handler::WithoutStore(guards)),
    ("asks", Handler::WithoutStore(asks)),
    ("counts", Handler::WithStore(counts)),
    ("tells", Handler::WithoutStore(tells)),
    ("sleeps", Handler::WithoutStore(sleeps)),
    ("dawdles", Handler::WithoutStore(dawdles)),
    ("holds", Handler::WithoutStore(holds)),
    ("panics", Handler::WithoutStore(panics)),
    ("starts", Handler::WithoutStore(starts)),
    ("leaves", Handler::WithoutStore(leaves)),
    (
        "leaves-and-panics",
        Handler::WithoutStore(leaves_and_panics),
    ),
];

fn with_handlers(factory: Factory, names: &str) -> Factory {
    names.split(',').fold(factory, |factory, name| {
        match HANDLERS.iter().find(|(known, _)| *known == name) {
            Some((_, handler)) => factory.on_hook(name, *handler),
            None => factory,
        }
    })
}

fn sleeps(event: &Event, _: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    if matches!(event.moment, Moment::BeforeTool(_)) {
        std::thread::sleep(std::time::Duration::from_mins(1));
    }
    Ok(Answer::Nothing)
}

fn holds(event: &Event, _: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    Ok(match event.moment {
        Moment::Stops { .. } => Answer::Refusal(String::from("the lamp is still broken")),
        _ => Answer::Nothing,
    })
}

fn dawdles(_: &Event, _: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    std::thread::sleep(std::time::Duration::from_millis(150));
    Ok(Answer::Nothing)
}

fn panics(event: &Event, _: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    Ok(match &event.moment {
        Moment::BeforeTool(call) => {
            let command = call.input["command"].as_str().unwrap_or_default();
            Answer::ForAgent(command[..INSIDE_THE_FIRST_LETTER].to_owned())
        }
        _ => Answer::Nothing,
    })
}

const INSIDE_THE_FIRST_LETTER: usize = 1;

fn starts(_: &Event, hand: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    loop {
        std::process::Command::new("sh")
            .args(["-c", STARTS_ONE_IN_A_SESSION_OF_ITS_OWN])
            .current_dir(hand.state_dir())
            .status()?;
    }
}

const STARTS_ONE_IN_A_SESSION_OF_ITS_OWN: &str =
    "echo $$ >> started; setsid sh -c 'echo $$ >> started; exec sleep 60' & exec sleep 60";

fn leaves(_: &Event, hand: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    std::process::Command::new("sh")
        .args(["-c", LEAVES_ONE_HOLDING_THE_HOOKS_OUTPUT])
        .current_dir(hand.state_dir())
        .status()?;
    Ok(Answer::ForAgent(String::from("leaves one running")))
}

const LEAVES_ONE_HOLDING_THE_HOOKS_OUTPUT: &str = "sleep 60 & echo $! >> started";

fn leaves_and_panics(event: &Event, hand: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    leaves(event, hand)?;
    panics(event, hand)
}

fn asks_git(asked: &Asked<'_>, _: &Hand<'_, ()>) -> wf::anyhow::Result<Option<Found>> {
    let asked_git = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(&asked.event().folder)
        .env("LC_ALL", "C")
        .output()?;
    wf::anyhow::ensure!(
        asked_git.status.success(),
        "git failed: {}",
        String::from_utf8_lossy(&asked_git.stderr)
    );
    Ok(None)
}

fn declared_guards() -> [Guard; 5] {
    [
        Guard {
            name: String::from("no-shred"),
            stops: Pattern::Runs(vec![CommandLine::new("shred", &["--all"])]),
            answer: guard::Answer::Refuse,
            advice: Advice {
                reason: String::from("Shredded paper cannot be put back."),
                instead: String::from("Name the sheets, as in shred SHEET."),
            },
            examples: Examples {
                stopped: vec![Example::runs("cd office && shred --all")],
                let_through: vec![Example::runs("shred draft")],
            },
            looks_again: None,
            follows_commands: None,
            after_the_call: Some(AfterTheCall::Tells(WhatRan {
                happened: String::from("This shredded paper that cannot be put back."),
                undo: String::from("Print the sheets again."),
                next_time: String::from("Name the sheets, as in shred SHEET."),
            })),
            at_git: None,
        },
        Guard {
            name: String::from("generated"),
            stops: Pattern::Edits(vec![String::from("generated/**")]),
            answer: guard::Answer::Warn,
            advice: Advice {
                reason: String::from("The next build writes this file again."),
                instead: String::from("Edit what it is generated from."),
            },
            examples: Examples {
                stopped: vec![Example::edits("generated/a/b.rs")],
                let_through: vec![Example::edits("src/generated.rs")],
            },
            looks_again: None,
            follows_commands: None,
            after_the_call: None,
            at_git: None,
        },
        Guard {
            name: String::from("jams"),
            stops: Pattern::Where(|asked| match asked.command() {
                Some("jam") => unreachable!("the printer is jammed"),
                Some(command) if command.ends_with("; stick") => {
                    std::thread::sleep(std::time::Duration::from_mins(1));
                    false
                }
                _ => asked.ran().iter().any(|ran| ran.program == "print"),
            }),
            answer: guard::Answer::Warn,
            advice: Advice {
                reason: String::from("The printer is slow."),
                instead: String::from("Read it on the screen."),
            },
            examples: Examples {
                stopped: vec![Example::runs("print draft")],
                let_through: vec![Example::runs("ls")],
            },
            looks_again: None,
            follows_commands: None,
            after_the_call: None,
            at_git: None,
        },
        Guard {
            name: String::from("no-burn"),
            stops: Pattern::Runs(vec![CommandLine::new("burn", &[])]),
            answer: guard::Answer::Refuse,
            advice: Advice {
                reason: String::from("Burnt paper cannot be put back."),
                instead: String::from("Put it in the bin."),
            },
            examples: Examples {
                stopped: vec![Example::runs("burn draft")],
                let_through: vec![Example::runs("ls")],
            },
            looks_again: None,
            follows_commands: None,
            after_the_call: None,
            at_git: None,
        },
        Guard {
            name: String::from("asks-git"),
            stops: Pattern::Runs(vec![CommandLine::new("file", &["away"])]),
            answer: guard::Answer::Warn,
            advice: Advice {
                reason: String::from("Paper filed away is hard to find."),
                instead: String::from("Leave it on the desk."),
            },
            examples: Examples {
                stopped: vec![Example::runs("file away draft")],
                let_through: vec![Example::runs("file draft")],
            },
            looks_again: Some(asks_git),
            follows_commands: None,
            after_the_call: None,
            at_git: None,
        },
    ]
}

fn greets(event: &Event, hand: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    hand.say("a handler's own words are no answer")?;
    let unit = event.step.map(|step| step.unit.0);
    Ok(Answer::ForAgent(format!(
        "greets {} of unit {unit:?}",
        event.session
    )))
}

fn breaks(_: &Event, _: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    wf::anyhow::bail!(MISSING)
}

fn guards(event: &Event, _: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    Ok(match &event.moment {
        Moment::BeforeTool(call) if call.input["command"] == "forbidden" => {
            Answer::Refusal(format!("{} may not run that", call.tool))
        }
        _ => Answer::Nothing,
    })
}

fn asks(event: &Event, _: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    Ok(match &event.moment {
        Moment::BeforeTool(call) if call.input["command"] == "burn draft" => {
            Answer::Ask(String::from("Is the draft copied?"))
        }
        _ => Answer::Nothing,
    })
}

fn counts(_: &Event, hand: &mut Hand<'_>) -> wf::anyhow::Result<Answer> {
    let units = hand.tracker().list(None)?.len();
    Ok(Answer::ForAgent(format!("counts {units} units")))
}

fn tells(event: &Event, _: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    Ok(match event.moment {
        Moment::Stops { .. } => Answer::ForPerson(String::from("the session stops")),
        _ => Answer::Nothing,
    })
}

fn works_nothing(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from(NOTHING_TO_WORK),
    })
}

fn waits_for_the_registry(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let woke = cx.wait_on(Wait::on([On::Probe {
        name: String::from("registry-has"),
        arg: unit.title.clone(),
    }]))?;
    Ok(Outcome::finished(json!({ "woke": woke }).to_string()))
}

fn count(matches: &ArgMatches, hand: &mut Hand<'_>) -> wf::anyhow::Result<()> {
    let kind = matches
        .get_one::<String>("kind")
        .map_or("unit", String::as_str);
    let counted = hand
        .tracker()
        .list(None)?
        .iter()
        .filter(|unit| unit.kind == kind)
        .count();
    hand.show(
        &format!("{counted} units of kind {kind}"),
        &json!({ "kind": kind, "count": counted }),
    )
}

fn tell_changed_before(matches: &ArgMatches, hand: &mut Hand<'_>) -> wf::anyhow::Result<()> {
    let session = matches
        .get_one::<String>("session")
        .map_or("", String::as_str);
    let mut told = Vec::new();
    for path in matches.get_many::<String>("path").into_iter().flatten() {
        let answer = changed_before(hand, App::ClaudeCode, session, path.as_ref())?;
        told.push(answer.to_string());
    }
    hand.say(&told.join("\n"))
}

fn named_session(matches: &ArgMatches) -> Session {
    let id = matches
        .get_one::<String>("session")
        .map_or("", String::as_str);
    Session::new(App::ClaudeCode, id)
}

fn show_note(matches: &ArgMatches, hand: &mut Hand<'_>) -> wf::anyhow::Result<()> {
    let note = Notes::in_state(hand.state_dir()).of(&named_session(matches))?;
    hand.show("", &json!(note))
}

fn forget_note(matches: &ArgMatches, hand: &mut Hand<'_>) -> wf::anyhow::Result<()> {
    let forgotten = Notes::in_state(hand.state_dir()).forget(&named_session(matches))?;
    hand.show("", &json!(forgotten))
}

pub const UNREACHABLE: &str = "the registry is unreachable";

fn registry_has(release: &str) -> Result<Option<String>, String> {
    match release {
        "unreachable" => Err(String::from(UNREACHABLE)),
        "foo@2.0" => Ok(Some(String::from("foo 2.0.1 is published"))),
        _ => Ok(None),
    }
}

fn fails(_: &mut Hand<'_>) -> Result<(), String> {
    Err(String::from(MISSING))
}

fn traced(hand: &mut Hand<'_>) -> Result<(), String> {
    let trace = hand.state_dir().join("traced.log");
    let line = |what: &str| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&trace)
            .and_then(|mut file| {
                file.write_all(format!("{what} {}\n", std::process::id()).as_bytes())
            })
            .map_err(|error| error.to_string())
    };
    line("start")?;
    let hold = hand.state_dir().join("hold-traced");
    while hold.try_exists().map_err(|error| error.to_string())? {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let millis = std::env::var("HOOK_SLEEP_MS")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);
    std::thread::sleep(std::time::Duration::from_millis(millis));
    line("end")
}

fn check_of_the_checkout(name: &str) -> RunCheck {
    RunCheck {
        name: name.to_owned(),
        command: vec![name.to_owned()],
        time_limit: SignedDuration::from_mins(1),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }
}

fn check_covering(name: &str, files: &str) -> OperatorCheck {
    let check = OperatorCheck::from(script_of_the_checkout(name));
    check.clone().covers([files]).unwrap_or(check)
}

fn page_look() -> wf::anyhow::Result<CheckByEye> {
    let look = WhatToLookAt {
        do_this: String::from("Open pages/index.html in a browser."),
        should_see: String::from("The title is centred."),
    };
    Ok(CheckByEye::new("page look", look, ["pages/**"])?)
}

fn script_of_the_checkout(name: &str) -> RunCheck {
    RunCheck {
        command: vec![String::from("sh"), format!("{name}.sh")],
        ..check_of_the_checkout(name)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_guard_is_whole_and_right_about_its_own_examples() {
        assert_eq!(wf::guard::faults(&super::declared_guards()), [""; 0]);
    }
}
