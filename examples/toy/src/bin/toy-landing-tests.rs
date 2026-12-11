use std::path::Path;
use std::process::{Command, ExitCode};

#[allow(clippy::print_stderr)]
fn main() -> ExitCode {
    if std::env::args().nth(1).is_some() {
        eprintln!(
            "usage: toy-landing-tests: runs, in the current directory's tree, the tests of every function written there"
        );
        return ExitCode::FAILURE;
    }
    let modules = match toy::landing_test_modules(Path::new(".")) {
        Ok(modules) => modules,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    if modules.is_empty() {
        eprintln!("no function is written in this tree, so there are no tests to run");
        return ExitCode::SUCCESS;
    }
    eprintln!(
        "the tests of the functions written in this tree: {}",
        modules.join(" ")
    );
    match Command::new("python3")
        .args(["-m", "unittest", "-q"])
        .args(&modules)
        .status()
    {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("error: python3: {error}");
            ExitCode::FAILURE
        }
    }
}
