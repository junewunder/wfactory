use std::process::ExitCode;

use serde::Serialize;
use store::Store;
use tracker::{LandedUnit, RunId};
use wf::clap::{Arg, ArgAction, ArgMatches, Command};
use wf::{Factory, Hand, Holds, Timestamp, anyhow, json};

const NOT_HELD: u8 = 1;
const CANNOT_TELL: u8 = 75;

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(
        Command::new("active")
            .about("Say whether the build the open run is using holds a commit: exits 0 if held, 1 if not held, 75 if it cannot tell")
            .arg(
                Arg::new("rev")
                    .required_unless_present("landed")
                    .help("A commit id, branch or tag of the checkout this runs in"),
            )
            .arg(
                Arg::new("landed")
                    .long("landed")
                    .action(ArgAction::SetTrue)
                    .conflicts_with("rev")
                    .help("List the units landed since the open run began whose landed commit its build does not hold or cannot tell about: exits 0 if it holds them all, 1 if one is not held, 75 if it cannot tell about one or no run is open"),
            ),
        CANNOT_TELL,
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    if matches.get_flag("landed") {
        return list_landed(hand);
    }
    let Some(rev) = matches.get_one::<String>("rev") else {
        anyhow::bail!("active needs a commit or --landed: see active --help");
    };
    let copy = hand.run_copy();
    let holds = hand.run_holds(&copy, rev);
    let mut human = format!("{rev}: {holds}");
    if let Ok(revision) = copy.revision() {
        human.push_str(&format!("\nthe run's copy was built from {revision}"));
    }
    let mut json = json!({"rev": rev, "revision": copy.revision().ok()});
    if let (Some(fields), wf::Value::Object(answer)) =
        (json.as_object_mut(), serde_json::to_value(&holds)?)
    {
        fields.extend(answer);
    }
    hand.show(&human, &json)?;
    Ok(exit_code(&holds))
}

fn exit_code(holds: &Holds) -> ExitCode {
    match holds {
        Holds::Held => ExitCode::SUCCESS,
        Holds::NotHeld => ExitCode::from(NOT_HELD),
        Holds::CannotTell { .. } => ExitCode::from(CANNOT_TELL),
    }
}

#[derive(Serialize)]
struct Landed {
    run: RunId,
    since: Timestamp,
    revision: Option<String>,
    landed: usize,
    without: Vec<Without>,
}

#[derive(Serialize)]
struct Without {
    #[serde(flatten)]
    unit: LandedUnit,
    #[serde(flatten)]
    holds: Holds,
}

fn list_landed(hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    let Some(open) = tracker::open_run_in(store.sql()?)? else {
        hand.show("no run is open", &json!({"run": null, "without": []}))?;
        return Ok(ExitCode::from(CANNOT_TELL));
    };
    let units = tracker::landed_since(store.sql()?, open.started_at)?;
    drop(store);
    let copy = hand.run_copy();
    let landed = Landed {
        run: open.id,
        since: open.started_at,
        revision: copy.revision().ok().map(str::to_owned),
        landed: units.len(),
        without: units
            .into_iter()
            .map(|unit| Without {
                holds: match &unit.commit {
                    Some(commit) => hand.run_holds(&copy, commit),
                    None => Holds::CannotTell {
                        why: String::from("the store has no landed commit for it"),
                    },
                },
                unit,
            })
            .filter(|unit| unit.holds != Holds::Held)
            .collect(),
    };
    hand.show(&landed.human(), &serde_json::to_value(&landed)?)?;
    Ok(exit_code(&landed.holds()))
}

impl Landed {
    fn holds(&self) -> Holds {
        let answers = || self.without.iter().map(|unit| &unit.holds);
        answers()
            .find(|holds| **holds == Holds::NotHeld)
            .or_else(|| answers().next())
            .cloned()
            .unwrap_or(Holds::Held)
    }

    fn human(&self) -> String {
        let Landed {
            run, since, landed, ..
        } = self;
        let mut lines = vec![if *landed == 0 {
            format!("no unit landed since run {run} began at {since}")
        } else if self.without.is_empty() {
            format!(
                "the run's copy holds each unit landed since run {run} began at {since}: {landed}"
            )
        } else {
            format!(
                "the run's copy is not known to hold {} of {landed} units landed since run {run} began at {since}:",
                self.without.len()
            )
        }];
        lines.extend(self.without.iter().map(|Without { unit, holds }| {
            format!(
                "{} (unit {})  {}  {holds}",
                unit.title,
                unit.unit,
                unit.commit.as_deref().unwrap_or("no commit"),
            )
        }));
        if let Some(revision) = &self.revision {
            lines.push(format!("the run's copy was built from {revision}"));
        }
        lines.join("\n")
    }
}
