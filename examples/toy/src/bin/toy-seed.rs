use std::path::PathBuf;
use std::process::ExitCode;

use wf::clap::builder::{PossibleValue, PossibleValuesParser};
use wf::clap::{self, Parser};

#[derive(Parser)]
#[command(
    name = "toy-seed",
    about = "Make a toy repository for the toy factory to work in",
    long_about = "Make a toy repository for the toy factory to work in: DIR/origin.git, a bare origin, and DIR/repo, a clone of it with a stub and tests for each function",
    arg_required_else_help = true
)]
struct Args {
    #[arg(
        value_name = "DIR",
        help = "The directory to make origin.git and repo in, itself made if it is missing"
    )]
    dir: PathBuf,
    #[arg(
        value_name = "FUNCTION",
        value_parser = known_functions(),
        help = "The functions to seed; with none named, all but those seeded only when named"
    )]
    functions: Vec<String>,
}

fn known_functions() -> PossibleValuesParser {
    let always = toy::FUNCTIONS
        .iter()
        .map(|function| PossibleValue::new(function.name));
    let only_when_named = toy::FOLDER_FUNCTIONS
        .iter()
        .map(|function| PossibleValue::new(function.name).help("Seeded only when named"));
    PossibleValuesParser::new(always.chain(only_when_named))
}

#[allow(clippy::print_stdout, clippy::print_stderr)]
fn main() -> ExitCode {
    let Args { dir, functions } = Args::parse();
    let names: Vec<&str> = if functions.is_empty() {
        toy::FUNCTIONS
            .iter()
            .map(|function| function.name)
            .collect()
    } else {
        functions.iter().map(String::as_str).collect()
    };
    match toy::seed(&dir, &names) {
        Ok(seeded) => {
            println!(
                "seeded {} functions in {}; run toy lane --name <name> and toy lander there, and the lane's scheduled function files a unit for each",
                names.len(),
                seeded.repo.display()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
