use std::io::Write;
use std::process::ExitCode;

use wf::clap::{Arg, ArgMatches, Command};
use wf::hook::{Answer, Event, Handler, Moment};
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
    let factory = if std::env::var_os("HOOK_HANDLERS").is_some() {
        with_handlers(factory)
    } else {
        factory
    };
    let factory = if std::env::var_os("HOOK_ENDLESS_LINE").is_some() {
        factory.start_line(ENDLESS)
    } else {
        factory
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

const ENDLESS: StartLine = StartLine {
    name: "endless",
    rank: 1,
    says: never_answers,
};

fn never_answers(_: &Start) -> wf::anyhow::Result<Says> {
    loop {
        std::thread::park();
    }
}

fn with_handlers(factory: Factory) -> Factory {
    factory
        .on_hook("greets", Handler::WithoutStore(greets))
        .on_hook("breaks", Handler::WithoutStore(breaks))
        .on_hook("guards", Handler::WithoutStore(guards))
        .on_hook("counts", Handler::WithStore(counts))
        .on_hook("tells", Handler::WithoutStore(tells))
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
