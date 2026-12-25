use std::path::Path;
use std::process::{Command, ExitCode};

const PROMPT_FILE: &str = "WF_PROMPT_FILE";
const SUBMIT: &str = "WF_SUBMIT";

#[allow(clippy::print_stderr)]
fn main() -> ExitCode {
    let (Ok(prompt_file), Ok(submit)) = (std::env::var(PROMPT_FILE), std::env::var(SUBMIT)) else {
        eprintln!(
            "error: toy-worker stands in for the model in a session, and needs two variables that a lane sets for each session it starts: {PROMPT_FILE}, the file that holds the prompt, and {SUBMIT}, the command that hands in the result. Let a lane start it: run `TOY_WORKER=toy-worker toy lane --name a` in a repo that toy-seed made"
        );
        return ExitCode::FAILURE;
    };
    match work(&prompt_file, &submit) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn work(prompt_file: &str, submit: &str) -> Result<(), toy::Error> {
    let prompt = std::fs::read_to_string(prompt_file)
        .map_err(|error| format!("{PROMPT_FILE} names {prompt_file}: {error}"))?;
    let answer = toy::stand_in(&prompt, Path::new("."))?;
    let submitted = Command::new("sh")
        .arg("-c")
        .arg(format!("{submit} --outcome \"$1\" --report \"$2\""))
        .args(["submit", answer.outcome(), answer.report()])
        .status()?;
    if submitted.success() {
        Ok(())
    } else {
        Err(format!("the command in {SUBMIT} failed: {submitted}").into())
    }
}
