use std::path::PathBuf;
use std::process::ExitCode;

#[allow(clippy::print_stdout, clippy::print_stderr)]
fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let (Some(dir), None) = (args.next().map(PathBuf::from), args.next()) else {
        eprintln!(
            "usage: py-to-rs-seed <dir>: makes <dir>/origin.git and <dir>/repo with the Python library to port"
        );
        return ExitCode::FAILURE;
    };
    match py_to_rs_factory::seed(&dir) {
        Ok(seeded) => {
            println!(
                "seeded {} Python functions in {}",
                py_to_rs_factory::FUNCTIONS.len(),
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
