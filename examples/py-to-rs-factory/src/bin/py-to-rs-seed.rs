#[path = "../../fixtures/mod.rs"]
mod fixtures;

use std::path::PathBuf;
use std::process::ExitCode;

use fixtures::LIBRARIES;

#[allow(clippy::print_stdout, clippy::print_stderr)]
fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let dir = args.next().map(PathBuf::from);
    let named = args.next();
    let library = match &named {
        None => LIBRARIES.first(),
        Some(named) => LIBRARIES.iter().find(|library| *named == *library.name),
    };
    let (Some(dir), Some(library), None) = (dir, library, args.next()) else {
        eprintln!(
            "usage: py-to-rs-seed <dir> [library]: makes <dir>/origin.git and <dir>/repo with a Python library to port, one of {}. The first is the default",
            LIBRARIES.map(|library| library.name).join(", ")
        );
        return ExitCode::FAILURE;
    };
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
