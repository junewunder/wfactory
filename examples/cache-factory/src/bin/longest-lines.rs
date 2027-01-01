#[path = "../longest_line.rs"]
mod longest_line;

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use kept_results::{Harness, Results};

fn measured(folder: &Path, harness: &Harness) -> Result<(), Box<dyn std::error::Error>> {
    let sources = longest_line::sources(folder)?;
    let got = Results::named(longest_line::KEPT_AS)
        .value("measure", longest_line::MEASURE)
        .each(harness, &sources, |sources| {
            Ok::<_, Infallible>(sources.iter().map(longest_line::of).collect())
        })?;
    println!("{}", longest_line::report(&sources, &got.results, got.made));
    if let Some(why) = got.not_kept {
        eprintln!("not kept: {why}");
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(folder), binary) = (args.next(), args.next()) else {
        eprintln!(
            "usage: longest-lines FOLDER [HARNESS], where HARNESS is the path below the top of this repository at which its harness is built"
        );
        return ExitCode::FAILURE;
    };
    let harness = binary.map_or_else(Harness::none, |binary| Harness::built_at(".", binary));
    match measured(&folder, &harness) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
