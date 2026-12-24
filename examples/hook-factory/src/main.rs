use std::io::Write;
use std::process::ExitCode;

use wf::clap::{Arg, ArgMatches, Command};
use wf::hook::{Answer, Event, Handler, Limits, Moment};
use wf::start::{Says, Start, StartLine};
use wf::{Cx, Factory, Hand, On, Outcome, SignedDuration, Stop, Unit, Wait, json};

pub const NOTHING_TO_WORK: &str = "this factory exists to test a factory's own commands and scheduled functions, and works no unit";
pub const MISSING: &str = "the planner's data is missing";

fn main() -> ExitCode {
    let interval = std::env::var("HOOK_INTERVAL_SECS")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(2);
    let factory = Factory::new("hook-factory")
        .built_from("examples/hook-factory/Cargo.toml", env!("CARGO_BIN_NAME"))
        .program("unit", works_nothing)
        .program("waits", waits_for_the_registry)
        .command(
            Command::new("count")
                .about("Count the units of one kind")
                .arg(Arg::new("kind").long("kind").default_value("unit")),
            count,
        )
        .every("fails", SignedDuration::from_hours(1), fails)
        .every("traced", SignedDuration::from_secs(interval), traced)
        .probe("registry-has", SignedDuration::from_mins(1), registry_has);
    let factory = match std::env::var("HOOK_HANDLERS") {
        Ok(names) => with_handlers(factory, &names),
        Err(_) => factory,
    };
    let factory = if std::env::var_os("HOOK_START_LINES").is_some() {
        START_LINES.into_iter().fold(factory, Factory::start_line)
    } else {
        factory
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

const HANDLERS: [(&str, Handler); 11] = [
    ("greets", Handler::WithoutStore(greets)),
    ("breaks", Handler::WithoutStore(breaks)),
    ("guards", Handler::WithoutStore(guards)),
    ("counts", Handler::WithStore(counts)),
    ("tells", Handler::WithoutStore(tells)),
    ("sleeps", Handler::WithoutStore(sleeps)),
    ("dawdles", Handler::WithoutStore(dawdles)),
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
    Ok(Outcome::Finished {
        note: json!({ "woke": woke }).to_string(),
    })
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
