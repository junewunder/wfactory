use std::process::{Command, ExitCode};

use wf::anyhow::{self, Context};
use wf::clap::{self, Arg, ArgMatches};
use wf::{Factory, Hand};

pub const RUN_TOOL: &str = "run-tool";
const TOOL: &str = "tool";
const THE_TOOLS_SETUP_IS_BROKEN: i32 = 3;
const COULD_NOT_RUN: u8 = 75;

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(
        clap::Command::new(RUN_TOOL)
            .about("Run a tool that exits 3 when its own setup is broken: exits 75 then, or if the tool cannot be run, and otherwise as the tool does")
            .arg(
                Arg::new(TOOL)
                    .value_name("TOOL")
                    .required(true)
                    .help("The program to run in this directory"),
            ),
        COULD_NOT_RUN,
        run,
    )
}

pub fn command_around(tool: String) -> Vec<String> {
    let this = wf::executable().map_or_else(
        |_| String::from(env!("CARGO_BIN_NAME")),
        |path| path.to_string_lossy().into_owned(),
    );
    vec![this, String::from(RUN_TOOL), tool]
}

fn run(matches: &ArgMatches, _: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let tool = matches
        .get_one::<String>(TOOL)
        .context("run-tool needs TOOL")?;
    let ended = Command::new(tool)
        .status()
        .with_context(|| format!("cannot run {tool}"))?;
    let code = match ended.code() {
        Some(THE_TOOLS_SETUP_IS_BROKEN) => COULD_NOT_RUN,
        Some(code) => u8::try_from(code)?,
        None => anyhow::bail!("{tool} gave no exit code: {ended}"),
    };
    Ok(ExitCode::from(code))
}
