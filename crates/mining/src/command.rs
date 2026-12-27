use std::fs::File;
use std::io::Write;
use std::path::Path;

use anyhow::Context;
use clap::{Arg, ArgAction, ArgMatches, Command};
use jiff::{SignedDuration, Timestamp};
use wf::{Factory, Hand};

use crate::assignment::AssignmentFiles;
use crate::calls::StateLog;
use crate::comparison::counts_no_sessions;
use crate::count::FrictionName;
use crate::sightings::sight;
use crate::subcommands::SUBCOMMANDS;
#[cfg(test)]
use crate::subcommands::compare::asked_to_compare;
use crate::unit_work::is_in_flight;

const ASSIGNMENT_FILE: &str = "assignment-file";
const RETIRES_WITH: &str = "retires-with";
const LOOK_FOR_SHARED_FIXES: &str = "shared-fixes";
const LOOK_EVERY: SignedDuration = SignedDuration::from_mins(15);

pub struct Subcommand {
    pub declare: fn() -> Command,
    pub run: fn(&ArgMatches, &InThisFactory, &mut Hand<'_>) -> anyhow::Result<()>,
}

pub struct InThisFactory {
    pub owner_jobs: Vec<String>,
    pub retires_with: Option<String>,
    assignment_files: AssignmentFiles,
}

impl InThisFactory {
    pub fn log(&self, hand: &Hand<'_>) -> anyhow::Result<StateLog> {
        Ok(StateLog::open(hand.state_dir())?.with_assignment_in(self.assignment_files.clone()))
    }
}

pub fn register(factory: Factory) -> Factory {
    register_naming(factory, &[], None)
}

pub fn register_naming(
    factory: Factory,
    assignment_files: &[&str],
    command_that_records_a_retirement: Option<&str>,
) -> Factory {
    let retires_with = Arg::new(RETIRES_WITH)
        .long(RETIRES_WITH)
        .hide(true)
        .default_values(command_that_records_a_retirement.map(str::to_owned));
    crate::spent_command::register(factory)
        .command(command(assignment_files).arg(retires_with), run)
        .every(LOOK_FOR_SHARED_FIXES, LOOK_EVERY, |hand| {
            look_for_shared_fixes(hand).map_err(|error| format!("{error:#}"))
        })
}

fn command(assignment_files: &[&str]) -> Command {
    Command::new("friction")
        .about("What recurs across sessions, with the sessions, units and example calls behind it")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(assignment_files_arg(assignment_files))
        .subcommands(SUBCOMMANDS.iter().map(|subcommand| (subcommand.declare)()))
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let here = InThisFactory {
        owner_jobs: hand
            .operator_jobs()
            .iter()
            .map(|job| job.name.clone())
            .collect(),
        retires_with: matches.get_one(RETIRES_WITH).cloned(),
        assignment_files: assignment_files(matches),
    };
    let (name, asked) = matches
        .subcommand()
        .context("friction needs a subcommand: friction --help lists them")?;
    let subcommand = SUBCOMMANDS
        .iter()
        .find(|subcommand| (subcommand.declare)().get_name() == name)
        .with_context(|| {
            format!("friction has no subcommand {name}: friction --help lists them")
        })?;
    (subcommand.run)(asked, &here, hand)
}

pub fn assignment_files_arg(files: &[&str]) -> Arg {
    Arg::new(ASSIGNMENT_FILE)
        .long(ASSIGNMENT_FILE)
        .hide(true)
        .action(ArgAction::Append)
        .default_values(files.iter().map(|&name| name.to_owned()))
}

pub fn assignment_files(matches: &ArgMatches) -> AssignmentFiles {
    let names: Vec<String> = matches
        .get_many(ASSIGNMENT_FILE)
        .unwrap_or_default()
        .cloned()
        .collect();
    AssignmentFiles::named(&names)
}

pub(crate) fn since(asked: &ArgMatches, now: Timestamp) -> anyhow::Result<Option<Timestamp>> {
    asked
        .get_one::<SignedDuration>("since")
        .map(|ago| {
            now.checked_sub(*ago)
                .with_context(|| format!("--since {ago} reaches before any time wf can name"))
        })
        .transpose()
}

pub(crate) fn parse_with_calls(text: &str) -> Result<FrictionName, String> {
    if counts_no_sessions(text) {
        return Err(format!(
            "{text} counts gathers, check runs, failed gate steps or review findings, not calls of a session, so it has no calls to write out: read it with friction show {text}"
        ));
    }
    text.parse()
        .map_err(|error: crate::NoFrictionName| error.to_string())
}

pub(crate) fn write_new(what: &str, file: &Path, text: &str) -> anyhow::Result<()> {
    File::create_new(file)
        .and_then(|mut created| created.write_all(text.as_bytes()))
        .with_context(|| {
            format!(
                "cannot write the {what} to {}: give --to a file that does not exist yet",
                file.display()
            )
        })
}

fn look_for_shared_fixes(hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let now = hand.now();
    let mut units = hand.tracker().list(None)?;
    units.retain(is_in_flight);
    if units.is_empty() {
        return Ok(());
    }
    sight(hand.root()?, hand.state_dir(), &units, now)
}

#[cfg(test)]
mod tests {
    use super::{asked_to_compare, assignment_files, command};
    use crate::assignment::AssignmentFiles;
    use crate::comparison::Sides;

    fn compared(sides: &[&str]) -> Result<Sides, String> {
        let words = ["friction", "compare", "detour:sleep-poll"];
        let matches = command(&[])
            .try_get_matches_from(words.iter().chain(sides))
            .map_err(|error| error.to_string())?;
        let (_, asked) = matches.subcommand().unwrap();
        Ok(asked_to_compare(asked).unwrap().sides)
    }

    #[test]
    fn a_comparison_takes_two_periods_or_two_builds_and_never_a_mix_or_half() {
        let first = ["--before", "2026-12-01..2026-12-08"];
        let second = ["--after", "2026-12-08..2026-12-15T07:30:00Z"];
        let old = ["--before-build", "aa"];
        let new = ["--after-build", "bb"];
        assert!(matches!(
            compared(&[first, second].concat()),
            Ok(Sides::Periods { .. })
        ));
        assert!(matches!(
            compared(&[old, new].concat()),
            Ok(Sides::Builds { .. })
        ));
        for refused in [
            vec![],
            first.to_vec(),
            second.to_vec(),
            old.to_vec(),
            new.to_vec(),
            [first, new].concat(),
            [old, second].concat(),
            [first, second, old, new].concat(),
            [first, second, new].concat(),
        ] {
            assert!(compared(&refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn a_period_that_holds_no_time_or_is_no_period_says_how_to_write_one() {
        for (before, why) in [
            ("2026-12-08..2026-12-01", "FROM must be earlier than TO"),
            ("2026-12-08..2026-12-08", "FROM must be earlier than TO"),
            ("2026-12-08", "write FROM..TO"),
            ("7d..2026-12-08", "give a date such as 2026-12-10"),
        ] {
            let said =
                compared(&["--before", before, "--after", "2026-12-09..2026-12-10"]).unwrap_err();
            assert!(said.contains(why), "{said}");
        }
    }

    #[test]
    fn a_friction_that_counts_no_sessions_is_sent_to_friction_show() {
        for name in [
            "detour:check-rerun-unchanged",
            "empty-input:issue.json",
            "gate-failure:1a2b3c4d",
            "review-finding:1a2b3c4d",
        ] {
            for asked in ["compare", "sample", "draft"] {
                let said = command(&[])
                    .try_get_matches_from(["friction", asked, name])
                    .unwrap_err()
                    .to_string();
                assert!(said.contains(&format!("friction show {name}")), "{said}");
            }
        }
    }

    #[test]
    fn the_assignment_files_named_at_registration_reach_the_command_that_runs() {
        let read_by = |names: &[&str]| {
            let matches = command(names)
                .try_get_matches_from(["friction", "list"])
                .unwrap();
            assignment_files(&matches)
        };
        assert_eq!(
            read_by(&["brief.md", "notes.md"]),
            AssignmentFiles::Named(["brief.md", "notes.md"].map(String::from).to_vec())
        );
        assert_eq!(read_by(&[]), AssignmentFiles::EveryGathered);
    }
}
