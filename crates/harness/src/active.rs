use std::process::ExitCode;

use wf::clap::{Arg, ArgMatches, Command};
use wf::{Factory, Hand, Holds, anyhow, json};

const NOT_HELD: u8 = 1;
const CANNOT_TELL: u8 = 75;

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(
        Command::new("active")
            .about("Say whether the build the open run is using holds a commit: exits 0 if held, 1 if not held, 75 if it cannot tell")
            .arg(
                Arg::new("rev")
                    .required(true)
                    .help("A commit id, branch or tag of the checkout this runs in"),
            ),
        CANNOT_TELL,
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let Some(rev) = matches.get_one::<String>("rev") else {
        anyhow::bail!("active needs a commit: see active --help");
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
    Ok(match holds {
        Holds::Held => ExitCode::SUCCESS,
        Holds::NotHeld => ExitCode::from(NOT_HELD),
        Holds::CannotTell { .. } => ExitCode::from(CANNOT_TELL),
    })
}
