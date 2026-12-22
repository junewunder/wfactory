#![deny(clippy::print_stdout, clippy::print_stderr)]

mod promises;
mod report;
mod rig;
mod solutions;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;
use std::time::{Duration, Instant};

use anyhow::ensure;
use clap::Parser;
use clap::builder::PossibleValuesParser;
use jiff::SignedDuration;

pub use promises::breaches;
pub use report::{Ended, Report};
pub use rig::scripted_worker;
pub use solutions::functions;

use rig::Rig;

#[derive(Debug, Parser)]
#[command(
    bin_name = "cargo xtask soak",
    about = "Run the toy factory with scripted workers for a bounded time and report what became of every unit",
    after_help = "Starts a real run under the systemd user session, in a repository, state directory and services of its own, and stops all of it at the end. Lists every unit by title then id with its state, its attempts and, when it is not done, the reason status gives. Then reads state.db and log.db, changing neither, and names each unit that two holders had at once, that had jobs of two attempts alive at once or whose transitions do not follow on, and each state change that only one of the two records. Exits non-zero on any of those, or when a unit is neither done nor explained."
)]
pub struct Options {
    #[arg(
        long = "for",
        value_name = "LENGTH",
        default_value = "5m",
        value_parser = length,
        help = "Stop this long after the run is up, such as 5s or 10m, unless the queue drains first"
    )]
    pub bound: Duration,
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..), help = "How many lanes the run keeps")]
    pub lanes: u32,
    #[arg(
        long = "function",
        value_name = "NAME",
        value_parser = PossibleValuesParser::new(functions()),
        help = "File a unit for this function; repeat it for more [default: every one]"
    )]
    pub functions: Vec<String>,
    #[arg(
        long = "hold",
        value_name = "NAME",
        value_parser = PossibleValuesParser::new(functions()),
        help = "Have this function's worker start and never finish; repeat it for more"
    )]
    pub held: Vec<String>,
    #[arg(
        long,
        help = "Seed the toy in this directory and leave it there, instead of in a temporary one removed at the end"
    )]
    pub dir: Option<PathBuf>,
}

impl Options {
    fn chosen(&self) -> Vec<&str> {
        functions()
            .into_iter()
            .filter(|name| {
                self.functions.is_empty() || self.functions.iter().any(|chosen| chosen == name)
            })
            .collect()
    }
}

fn length(text: &str) -> Result<Duration, String> {
    SignedDuration::from_str(text)
        .ok()
        .and_then(|length| Duration::try_from(length).ok())
        .filter(|length| !length.is_zero())
        .ok_or_else(|| format!("{text:?} is not a length: give one such as 5s or 10m"))
}

#[derive(Debug, Clone)]
pub struct Programs {
    pub toy: PathBuf,
    pub toy_seed: PathBuf,
}

impl Programs {
    pub fn beside(dir: &Path) -> Programs {
        Programs {
            toy: dir.join("toy"),
            toy_seed: dir.join("toy-seed"),
        }
    }
}

pub fn run(
    programs: &Programs,
    options: &Options,
    clock: &dyn Fn() -> Instant,
    out: &mut dyn Write,
) -> anyhow::Result<ExitCode> {
    let chosen = options.chosen();
    for held in &options.held {
        ensure!(
            chosen.contains(&held.as_str()),
            "--hold {held} holds no worker, as no unit is filed for {held}: add --function {held}"
        );
    }
    let report = match &options.dir {
        Some(dir) => {
            std::fs::create_dir_all(dir)?;
            soak(programs, options, &chosen, &dir.canonicalize()?, clock)?
        }
        None => {
            let dir = tempfile::tempdir()?;
            soak(programs, options, &chosen, dir.path(), clock)?
        }
    };
    write!(out, "{report}")?;
    Ok(if report.passes() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn soak(
    programs: &Programs,
    options: &Options,
    chosen: &[&str],
    dir: &Path,
    clock: &dyn Fn() -> Instant,
) -> anyhow::Result<Report> {
    let rig = Rig::seed(programs, dir, chosen, &options.held, clock)?;
    rig.up(options.lanes)?;
    let ended = rig.until_drained(options.bound)?;
    rig.down()?;
    rig.report(ended)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Options, clap::Error> {
        Options::try_parse_from([&["soak"], args].concat())
    }

    #[test]
    fn every_function_is_soaked_unless_some_are_named() {
        assert_eq!(parsed(&[]).unwrap().chosen(), functions());
        let two = parsed(&["--function", "roman", "--function", "clamp"]).unwrap();
        assert_eq!(two.chosen(), ["clamp", "roman"]);
    }

    #[test]
    fn a_length_of_nothing_or_an_unknown_function_is_refused() {
        for args in [["--for", "0s"], ["--for", "-5s"], ["--function", "made_up"]] {
            assert!(parsed(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn a_hold_on_a_function_with_no_unit_is_refused_before_anything_starts() {
        let options = parsed(&["--function", "clamp", "--hold", "roman"]).unwrap();
        let nowhere = Programs::beside(Path::new("/nowhere"));
        let unread = || panic!("nothing may start");
        let refused = run(&nowhere, &options, &unread, &mut Vec::new()).unwrap_err();
        assert!(
            refused.to_string().contains("add --function roman"),
            "{refused}"
        );
    }
}
