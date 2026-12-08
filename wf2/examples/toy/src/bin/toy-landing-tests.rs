use std::path::Path;
use std::process::{Command, ExitCode};

#[allow(clippy::print_stderr)]
fn main() -> ExitCode {
    let Some(name) = std::env::args().nth(1) else {
        eprintln!(
            "usage: toy-landing-tests <function>: runs, in the current directory's tree, the tests of every function written there and of <function>"
        );
        return ExitCode::FAILURE;
    };
    let modules = match toy::landing_test_modules(&name, Path::new(".")) {
        Ok(modules) => modules,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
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
