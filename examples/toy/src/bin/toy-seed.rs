use std::path::PathBuf;
use std::process::ExitCode;

#[allow(clippy::print_stdout, clippy::print_stderr)]
fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(dir) = args.next().map(PathBuf::from) else {
        let only_when_named: Vec<&str> = toy::FOLDER_FUNCTIONS
            .iter()
            .map(|function| function.name)
            .collect();
        eprintln!(
            "usage: toy-seed <dir> [function...]: makes <dir>/origin.git and <dir>/repo with a stub and tests per toy function, or per function named; seeded only when named: {}",
            only_when_named.join(", ")
        );
        return ExitCode::FAILURE;
    };
    let named: Vec<String> = args
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    let names: Vec<&str> = if named.is_empty() {
        toy::FUNCTIONS
            .iter()
            .map(|function| function.name)
            .collect()
    } else {
        named.iter().map(String::as_str).collect()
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
