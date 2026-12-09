use std::io::Write;
use std::process::ExitCode;

use wf::clap::{Arg, ArgMatches, Command};
use wf::{Cx, Factory, Hand, Outcome, SignedDuration, Stop, Task, json};

pub const NOTHING_TO_WORK: &str = "this factory exists to test a factory's own commands and scheduled functions, and works no task";
pub const MISSING: &str = "the planner's data is missing";

fn main() -> ExitCode {
    let factory = Factory::new("hook-factory")
        .program("task", works_nothing)
        .command(
            Command::new("count")
                .about("Count the tasks of one kind")
                .arg(Arg::new("kind").long("kind").default_value("task")),
            count,
        )
        .every("fails", SignedDuration::from_hours(1), fails)
        .every("traced", SignedDuration::from_secs(2), traced);
    if std::env::var_os("HOOK_CLASH").is_some() {
        factory
            .command(Command::new("land").alias("lander"), count)
            .main()
    } else {
        factory.main()
    }
}

fn works_nothing(_: &mut Cx<'_>, _: &Task) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from(NOTHING_TO_WORK),
    })
}

fn count(matches: &ArgMatches, hand: &mut Hand<'_>) -> wf::anyhow::Result<()> {
    let kind = matches
        .get_one::<String>("kind")
        .map_or("task", String::as_str);
    let counted = hand
        .tracker()
        .list(None)?
        .iter()
        .filter(|task| task.kind == kind)
        .count();
    hand.show(
        &format!("{counted} tasks of kind {kind}"),
        &json!({ "kind": kind, "count": counted }),
    )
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
            .and_then(|mut file| writeln!(file, "{what} {}", std::process::id()))
            .map_err(|error| error.to_string())
    };
    line("start")?;
    let millis = std::env::var("HOOK_SLEEP_MS")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);
    std::thread::sleep(std::time::Duration::from_millis(millis));
    line("end")
}
