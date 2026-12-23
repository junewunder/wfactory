use std::num::NonZeroUsize;

use anyhow::Context;
use clap::{Arg, ArgAction, ArgMatches, Command};
use jiff::{SignedDuration, Timestamp};
use wf::{Factory, Hand};

use crate::calls::StateLog;
use crate::friction::friction;
use crate::shared_fixes::shared_fixes;
use crate::sightings::{News, sight};
use crate::unit_work::is_in_flight;

const OWNER_JOB: &str = "owner-job";
const LOOK_FOR_SHARED_FIXES: &str = "shared-fixes";
const LOOK_EVERY: SignedDuration = SignedDuration::from_mins(15);

pub fn register(factory: Factory, owner_jobs: &[String]) -> Factory {
    factory
        .command(command(owner_jobs), run)
        .every(LOOK_FOR_SHARED_FIXES, LOOK_EVERY, |hand| {
            look_for_shared_fixes(hand).map_err(|error| format!("{error:#}"))
        })
}

fn command(owner_jobs: &[String]) -> Command {
    Command::new("friction")
        .about("What recurs across sessions, with the sessions, units and example calls behind it")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .arg(
            Arg::new(OWNER_JOB)
                .long(OWNER_JOB)
                .hide(true)
                .action(ArgAction::Append)
                .default_values(owner_jobs.to_vec()),
        )
        .subcommand(
            Command::new("list")
                .about("Rank recurring calls and named detours, and list empty and failed gathers")
                .after_help("Most sessions first, then most units, then most calls. A session is one run of a lane's session or of a reviewer. SESSIONS reads as sessions with the friction, of the sessions judged. A session is not judged when calls it ran are missing from the log, when it ran before the log had an event the count reads, when an input was cut at the limit and nothing in the session matched, or when the count needs what the session was offered and that is unknown. Each record and the whole list say how many were not judged and why. The list calls a session judged when every kind of friction could be judged in it. A call that repeats a shape within itself counts once, where report tools counts each time. A name is its kind and a hash of its title, or for a detour or gathered input its kind and title, so it stays the same from run to run.\n\ndetour:assignment-reread is listed from one call. It counts the calls that fetched the assignment again before the session first edited a file: read_inputs, a read of the gathered file, or github_read or gh issue view on the unit's own issue. The first fetch is not counted, and a session that never edited is counted whole.\n\ndetour:jobs-directory-search is listed from two calls. It counts the Bash calls that list, search, glob in or change into the directory every job of this state directory writes its output to. Reading one named output file is not counted.\n\ndetour:offered-command-in-shell is listed from two calls. It counts the Bash calls in which a command begins with the words of a check or job the session was offered, whatever follows them, also when a hook then refused the call. A table after the list gives each offered name, from one call: of the judged sessions offered it, those that ran it in the shell, those that asked for it with run_check or start_job, and those that did both. A command that begins with several offered commands counts under the longest. A session whose offer the store does not hold is not judged for it.\n\ndetour:sleep-poll is listed from one call. It is a loop of a session that slept in the shell and then looked at a job or check: a Bash call that runs sleep, where that call or the next one is run_check, job, the factory's own job command, or a look at a file in the jobs directory. A call that also asks a server with curl or wget slept for the server, so it counts only when it looks at a job itself. CALLS is the number of loops, and friction show gives the loops of each session. Listed apart, and no detour, is how often job or run_check answered that one job was still running, counted by when it answered: several such calls can be one long wait.\n\ndetour:check-rerun-unchanged is a group of its own after the list. It counts runs of a check, not calls: several run_check calls that follow one job are one run. A run counts when an earlier run of the same check, with the same command and for the same unit, had ended on the same tree before it was launched. Reruns after a pass, after a failure and after a run that gave no verdict, such as one stopped by a restart, are apart, by the latest earlier run on that tree that gave a verdict. A pass during which the files changed is no earlier run, since the gate cannot take it. The time is from the job's launch to its end. A run with no recorded tree, such as a check that runs in a tree of its own, is not judged. With --since, a run counts when it ended in the period or is still running, whenever the earlier run was.\n\nempty-input:NAME counts gathers of NAME that returned only whitespace, JSON null, an empty JSON string, an empty object or an empty array. The total examined counts successful gathers. Failures count separately. The list names up to five affected units per input. Use friction show empty-input:NAME for all of them. With --since, a gather counts when it ended in the period.\n\nSessions the owner opened are a group of their own at the end: how many started, their calls and refusals by harness tool, and for each owner job the factory offers, the sessions that started it, of those that started, and the times it was started. One such session is one run of the tool server (wf mcp) outside a lane. It counts in the period when the last thing it asked for, or its start, is in it, and then counts whole. When it took a unit, the calls copied from its thread count under that unit in the list above. They include its harness tool calls, so never add the two totals.")
                .arg(
                    Arg::new("since")
                        .long("since")
                        .value_parser(wf::parse_report_window)
                        .help("Only sessions and gathers that ended, or owner sessions that last asked for something, this recently, such as 2h or 7d (each day is 24 hours)"),
                ),
        )
        .subcommand(
            Command::new("shared")
                .about("Find runs of added lines that two or more units carry to the same file")
                .after_help("Reads every claimed, waiting or ready unit, uncommitted and untracked files included, and writes nothing. A unit's work is compared with where it started, both as it stands and as it stood before each merge of the default branch, so a fix that another unit landed first still counts for each unit that had made it. A unit that landed is read from the commit it landed as.\n\nTwo lines are the same when they differ only in whitespace: indentation, the width of a gap and blank lines do not count. A run needs three lines, blank ones and leading ones that only close something not counted, and three of them must hold a letter or a digit, or two if the run holds a whole block: a line that ends in an opening bracket and a later one that begins with a closing bracket. So one value, one line beside it and the bracket that ends their block, shared by two otherwise different changes, are no run. A shorter run that a listed one already shows is left out. Most units first, then most lines. A name is a hash of the path and the lines, so it stays the same from run to run.")
                .arg(
                    Arg::new("since")
                        .long("since")
                        .value_parser(wf::parse_report_window)
                        .help("Also read the units that finished this recently, such as 2h or 7d (each day is 24 hours)"),
                ),
        )
        .subcommand(
            Command::new("news")
                .about("List shared fixes by when they were first seen, with the units that started after that and came to carry them too")
                .after_help("A lane looks for what friction shared finds every fifteen minutes while it is between units, and keeps each fix the first time it sees its name. Run the scheduled function shared-fixes by hand to look now. Newest first.\n\nA unit seen to carry the lines later is added to the fix, also when it is the only one in flight that carries them. A unit whose first claim came after the fix was first seen is listed as started after it: landing the fix by then would have spared it. A unit that was claimed before that and added the lines later is listed apart.")
                .arg(
                    Arg::new("since")
                        .long("since")
                        .value_parser(wf::parse_report_window)
                        .help("Only fixes first seen this recently, such as 2h or 7d (each day is 24 hours)"),
                ),
        )
        .subcommand(
            Command::new("offered")
                .about("Show how many sessions called each check, job and tool they were offered")
                .after_help("Session and review steps count separately. Each row counts sessions that called the name out of those offered it, all their calls and when the last call was logged. A run_check or start_job request counts for both the command and the tool only when the session was offered that command. Sessions with unknown offers, no matching tools.offered event or missing calls are left out and counted. The period for a name nobody called runs from the first to the last session offered it.")
                .arg(
                    Arg::new("since")
                        .long("since")
                        .value_parser(wf::parse_report_window)
                        .help("Count whole sessions that ended this recently, such as 2h or 7d (each day is 24 hours)"),
                )
                .arg(
                    Arg::new("min-sessions")
                        .long("min-sessions")
                        .value_parser(clap::value_parser!(NonZeroUsize))
                        .default_value("10")
                        .help("List a name nobody called separately once this many sessions were offered it"),
                ),
        )
        .subcommand(
            Command::new("show")
                .about("Show one friction record over the whole history, with up to five examples for recurring calls")
                .arg(
                    Arg::new("name")
                        .value_name("NAME")
                        .required(true)
                        .help("The name friction list gives, such as command:1a2b3c4d"),
                ),
        )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let owner_jobs: Vec<String> = matches
        .get_many::<String>(OWNER_JOB)
        .unwrap_or_default()
        .cloned()
        .collect();
    match matches.subcommand() {
        Some(("shared", asked)) => return shared(asked, hand),
        Some(("news", asked)) => return news(asked, hand),
        _ => {}
    }
    let log = StateLog::open(hand.state_dir())?;
    match matches.subcommand() {
        Some(("list", asked)) => {
            let since = asked.get_one::<SignedDuration>("since").copied();
            let since_micros = wf::since_micros(hand.now(), since)?;
            let found = friction(&log.calls(since_micros, &owner_jobs)?);
            hand.show(&found.human(), &serde_json::to_value(&found)?)
        }
        Some(("offered", asked)) => {
            let since = asked.get_one::<SignedDuration>("since").copied();
            let since_micros = wf::since_micros(hand.now(), since)?;
            let min_sessions = asked
                .get_one::<NonZeroUsize>("min-sessions")
                .context("friction offered needs a minimum session count")?;
            let found = log.offered(since_micros, min_sessions.get())?;
            hand.show(&found.human(), &serde_json::to_value(&found)?)
        }
        Some(("show", asked)) => {
            let name = asked
                .get_one::<String>("name")
                .context("friction show needs a NAME")?;
            let found = friction(&log.calls(None, &owner_jobs)?);
            if *name == found.check_reruns.name {
                let reruns = &found.check_reruns;
                return hand.show(&reruns.human(), &serde_json::to_value(reruns)?);
            }
            if let Some(input) = found.empty_inputs.iter().find(|input| input.name == *name) {
                return hand.show(&input.human(), &serde_json::to_value(input)?);
            }
            let shown = found.named(name).with_context(|| {
                format!("no friction is named {name}: friction list shows every name, and friction shared shows each shared-fix whole")
            })?;
            hand.show(&shown.human(), &serde_json::to_value(shown)?)
        }
        _ => anyhow::bail!("friction needs list, shared, news, offered or show"),
    }
}

fn since(asked: &ArgMatches, now: Timestamp) -> anyhow::Result<Option<Timestamp>> {
    asked
        .get_one::<SignedDuration>("since")
        .map(|ago| {
            now.checked_sub(*ago)
                .with_context(|| format!("--since {ago} reaches before any time wf can name"))
        })
        .transpose()
}

fn shared(asked: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let since = since(asked, hand.now())?;
    let units = hand.tracker().list(None)?;
    let found = shared_fixes(hand.root()?, hand.state_dir(), &units, since)?;
    hand.show(&found.human(), &serde_json::to_value(&found)?)
}

fn news(asked: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let news = News::read(hand.state_dir(), since(asked, hand.now())?)?;
    hand.show(&news.human(), &serde_json::to_value(&news)?)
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
    use super::{OWNER_JOB, command};

    #[test]
    fn the_owner_jobs_given_at_registration_reach_the_command_that_runs() {
        let names = ["gate", "build"].map(String::from);
        let matches = command(&names)
            .try_get_matches_from(["friction", "list"])
            .unwrap();
        let given: Vec<&String> = matches.get_many(OWNER_JOB).unwrap().collect();
        assert_eq!(given, names.iter().collect::<Vec<_>>());
        assert!(
            command(&[])
                .try_get_matches_from(["friction", "list"])
                .is_ok()
        );
    }
}
