use std::path::PathBuf;
use std::process::ExitCode;

#[allow(clippy::print_stdout, clippy::print_stderr)]
fn main() -> ExitCode {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!(
            "usage: toy-seed <dir>: makes <dir>/origin.git and <dir>/repo with a task per toy function"
        );
        return ExitCode::FAILURE;
    };
    let names: Vec<&str> = toy::FUNCTIONS
        .iter()
        .map(|function| function.name)
        .collect();
    match toy::seed(&dir, &names) {
        Ok(seeded) => {
            println!(
                "seeded {} tasks in {}; run toy lane --name <name> and toy lander there",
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
