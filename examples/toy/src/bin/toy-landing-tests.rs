use std::path::Path;
use std::process::{Command, ExitCode};

#[allow(clippy::print_stderr)]
fn main() -> ExitCode {
    let among: Vec<String> = std::env::args().skip(1).collect();
    if let Some(unknown) = among.iter().find(|name| {
        name.starts_with('-') || !toy::FUNCTIONS.iter().any(|function| function.name == *name)
    }) {
        let known: Vec<&str> = toy::FUNCTIONS
            .iter()
            .map(|function| function.name)
            .collect();
        eprintln!(
            "usage: toy-landing-tests [function...]: runs, in the current directory's tree, the tests of every function written there, or of those named among {}; {unknown} is not one",
            known.join(", ")
        );
        return ExitCode::FAILURE;
    }
    let modules = match toy::landing_test_modules_among(Path::new("."), &among) {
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
