use std::path::PathBuf;
use std::process::ExitCode;

use wf::anyhow::{self, Context};
use wf::clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, json};

use crate::compare::{COMPILER_SHOWN_CHARACTERS, IF_WRITTEN, excerpt, module_and_function};
use crate::{Bench, Linked};

pub const STARTS_NO_PROGRAM_COMMAND: &str = "starts-no-program";
const REFUSED: u8 = 1;
const COULD_NOT_CHECK: u8 = 75;

pub fn register(factory: Factory) -> Factory {
    factory.command_with_exit_code(
        Command::new(STARTS_NO_PROGRAM_COMMAND)
            .about("Say whether a Rust port could start another program, such as python3 to ask the original: exits 0 if it cannot, 1 if it can or does not build with unsafe code forbidden, 75 if that could not be checked")
            .long_about("Say whether a Rust port could start another program, such as python3 to ask the original. The port is built and never run. What std starts a program with is linked in only when the port's function can reach it, so a program that no input shows is found too, and a port that only names std::process is not refused. Unsafe code is refused because it could start one without std. What a port reads or writes is not looked at. Exits 0 if it can start none, 1 if it can or does not build with unsafe code forbidden, 75 if that could not be checked.")
            .arg(
                Arg::new("original")
                    .value_name("MODULE:FUNCTION")
                    .required(true)
                    .value_parser(module_and_function)
                    .help("The Python function, such as catalogue.text_key:text_key. The port is a pub fn of the same name"),
            )
            .arg(
                Arg::new("port")
                    .long("port")
                    .value_name("FILE")
                    .required(true)
                    .value_parser(value_parser!(PathBuf))
                    .help("The Rust file, as compare takes it"),
            )
            .arg(
                Arg::new(IF_WRITTEN)
                    .long(IF_WRITTEN)
                    .action(ArgAction::SetTrue)
                    .help("Exit 0 when there is no file at --port, as compare does"),
            ),
        COULD_NOT_CHECK,
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<ExitCode> {
    let (_, function) = matches
        .get_one::<(String, String)>("original")
        .context("starts-no-program needs MODULE:FUNCTION")?;
    let port = matches
        .get_one::<PathBuf>("port")
        .context("starts-no-program needs --port")?;
    let shown = port.display();
    let refused = ExitCode::from(REFUSED);
    let (exit_code, human, json) = match Bench::default()
        .link_without_unsafe(function, port)
        .map_err(anyhow::Error::msg)?
    {
        Linked::StartsNoProgram => (
            ExitCode::SUCCESS,
            format!("starts no program: {shown}"),
            json!({"verdict": "starts_no_program"}),
        ),
        Linked::CanStartAProgram => (
            refused,
            format!(
                "refused: {function} in {shown} can start another program. A port answers by itself: remove every std::process::Command it runs"
            ),
            json!({"verdict": "can_start_a_program"}),
        ),
        Linked::NoPort if matches.get_flag(IF_WRITTEN) => (
            ExitCode::SUCCESS,
            format!("not checked: no port is written at {shown}"),
            json!({"verdict": "not_written", "missing_port": port}),
        ),
        Linked::NoPort => (
            refused,
            format!("refused: there is no port at {shown}"),
            json!({"verdict": "refused", "missing_port": port}),
        ),
        Linked::NotWithoutUnsafe { output } => (
            refused,
            format!(
                "refused: {shown} does not build with unsafe code forbidden, which could start another program unseen\n{}",
                excerpt(&output, 0, COMPILER_SHOWN_CHARACTERS)
            ),
            json!({"verdict": "does_not_build_without_unsafe", "does_not_build": output}),
        ),
    };
    hand.show(&human, &json)?;
    Ok(exit_code)
}
