#[path = "../../fixtures/mod.rs"]
mod fixtures;

use std::path::PathBuf;
use std::process::ExitCode;

use wf::clap::builder::{PossibleValuesParser, TypedValueParser};
use wf::clap::{self, Parser};

use fixtures::{LIBRARIES, Library};

#[derive(Parser)]
#[command(
    name = "py-to-rs-seed",
    about = "Make a repository with a Python library for the py-to-rs factory to port",
    long_about = "Make a repository with a Python library for the py-to-rs factory to port: DIR/origin.git, a bare origin, and DIR/repo, a clone of it that holds the library",
    arg_required_else_help = true
)]
struct Args {
    #[arg(
        value_name = "DIR",
        help = "The directory to make origin.git and repo in, itself made if it is missing"
    )]
    dir: PathBuf,
    #[arg(
        value_name = "LIBRARY",
        value_parser = known_library(),
        default_value = LIBRARIES[0].name,
        help = "The Python library to seed"
    )]
    library: &'static Library,
}

fn known_library() -> impl TypedValueParser<Value = &'static Library> {
    PossibleValuesParser::new(LIBRARIES.map(|library| library.name)).try_map(|named| {
        LIBRARIES
            .into_iter()
            .find(|library| library.name == named)
            .ok_or("no library has this name")
    })
}

#[allow(clippy::print_stdout, clippy::print_stderr)]
fn main() -> ExitCode {
    let Args { dir, library } = Args::parse();
    match library.seed(&dir) {
        Ok(seeded) => {
            println!(
                "seeded the Python library {} in {}",
                library.name,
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
