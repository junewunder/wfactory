use std::fs::File;
use std::io::Write;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use store::Store;
use wf::{Factory, Hand};

use crate::calls::StateLog;
use crate::comparison::{Asked, Period, Sides, ToolName, counts_no_sessions, parse_friction};
use crate::count::FrictionName;
use crate::friction::{Kind, friction};
use crate::review_findings::{ReviewFindings, review_findings};
use crate::sent_back::{SentBack, sent_back};
use crate::shared_fixes::shared_fixes;
use crate::sightings::{News, sight};
use crate::unit_work::is_in_flight;

const OWNER_JOB: &str = "owner-job";
const LOOK_FOR_SHARED_FIXES: &str = "shared-fixes";
const LOOK_EVERY: SignedDuration = SignedDuration::from_mins(15);
const BEFORE: &str = "before";
const AFTER: &str = "after";
const BEFORE_BUILD: &str = "before-build";
const AFTER_BUILD: &str = "after-build";

pub fn register(factory: Factory, owner_jobs: &[String]) -> Factory {
    crate::spent_command::register(factory)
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
                .after_help("Reads every claimed, waiting, ready or landing unit, uncommitted and untracked files included, and writes nothing. A unit's work is compared with where it started, both as it stands and as it stood before each merge of the default branch, so a fix that another unit landed first still counts for each unit that had made it. A unit that landed is read from the commit it landed as.\n\nTwo lines are the same when they differ only in whitespace: indentation, the width of a gap and blank lines do not count. A run needs three lines, blank ones and leading ones that only close something not counted, and three of them must hold a letter or a digit, or two if the run holds a whole block: a line that ends in an opening bracket and a later one that begins with a closing bracket. So one value, one line beside it and the bracket that ends their block, shared by two otherwise different changes, are no run. A shorter run that a listed one already shows is left out. Most units first, then most lines. A name is a hash of the path and the lines, so it stays the same from run to run.")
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
            Command::new("sent-back")
                .about("Rank what failed check steps failed on and what reviews found, by how many units it sent back")
                .after_help("Most units first, then most failures. Reads the check steps of every unit, those before a landing included. A session's own run_check is no check step. A step that gave no verdict is not counted, nor is a run at a change's base. A step whose check fails at the base too is counted, also when the gate then passed it.\n\nA step counts once under each thing it failed on, so the rows can add up to more than the failed steps. When the check has a pattern for its failures, those are the names it recorded. Otherwise they come from the output the step kept, its last 4000 bytes, so what was printed earlier is not seen. The first of these that is there is used:\n  1. failed tests, by name, and compiler or lint errors that point at a file. An error counts under its lint when its note or link names one, and otherwise under its message.\n  2. other lines that start with error, but not those of cargo that only say something failed.\n  3. the message the gate ends with, after Error:, each of its lines on its own.\nIn a message, quoted text reads <text>, a path <path> and a number <n>, and a list of them reads as one. A step with no exit code, such as one past its time limit, counts under the reason wf recorded.\n\nA step with none of these counts under its check as unrecognized. A name is a hash of the title, so it stays the same from run to run, and friction show gives up to five of the steps behind it.\n\nReview findings follow in a table of their own, from every review that asked for a fix. Each review is split by one rule:\n  1. if it has numbered items at the left margin (1. or **1.), each is a finding.\n  2. otherwise, if it has bullets at the left margin, each is a finding.\n  3. otherwise each paragraph is a finding.\nA finding runs to the next one or to the next # heading, and what stands before the first is in none. Indented lines, bold labels and nested bullets stay in their item. The rule does not know what a heading, a bold line or a code block says, so a review laid out in another way may be split wrongly: bullets under numbered items that list what was found right belong to the last item, for example, and a verdict in a paragraph of its own counts as a finding where there are no items.\n\nA finding is known by its first sentence that says something, in lower case, with placeholders as above. A sentence ends at its full stop, question mark or exclamation mark, and may wrap over several lines: a line break alone does not end it. It also ends at a blank line, before a nested item, and after a title that is all in bold and has its lines to itself. A title that is not bold and has no full stop is read together with the line below it. Placeholders and words that say little, such as file, line, add, fix and doesn't, are not compared, so two findings about one file do not match for that. Each finding is held against the first finding of every group, oldest review first. It joins the group whose first finding shares the most with it, if that is at least half of all the different words the two sentences hold, endings such as -s and -ed aside, and the older group when two share as much. Otherwise it starts a group. A group is named after its first finding, so later ones do not change its name.\n\nOnly findings of two or more units are listed, most units first, then most findings. A finding repeated in later rounds of one unit counts that unit once. The last line says how many findings matched no other unit's. With --since, only findings of reviews that ended in the period are counted.")
                .arg(
                    Arg::new("since")
                        .long("since")
                        .value_parser(wf::parse_report_window)
                        .help("Only steps and reviews that ended this recently, such as 2h or 7d (each day is 24 hours)"),
                ),
        )
        .subcommand(
            Command::new("show")
                .about("Show one friction record over the whole history, with up to five examples for recurring calls, gate failures and review findings")
                .arg(
                    Arg::new("name")
                        .value_name("NAME")
                        .required(true)
                        .help("The name friction list gives, such as command:1a2b3c4d"),
                ),
        )
        .subcommand(sample())
        .subcommand(draft())
        .subcommand(compare())
}

fn sample() -> Command {
    Command::new("sample")
        .about("Write the calls around a friction to a file, with only what may be made public")
        .after_help("Takes the first three sessions friction show gives examples from and labels them A, B and C. Each line is the call's position in its session, its tool and no more than this:\n  Bash: each command's shape. A program, subcommand or long flag is written only when wf knows it as a common one, and otherwise reads <program>, <arg> or <flag>. A program run as ./FILE or by its whole path is written as a path. A short flag keeps its first letter, and what follows it reads <v> unless wf knows the letters as common ones. A path inside the session's work tree is relative to it, any other path is <outside>, quoted text is <str>, and every other argument is a placeholder. An inline script shows only its interpreter.\n  Read, Edit, Write, NotebookEdit, Grep and Glob: the path, relative to the work tree, or <outside>.\n  Any other tool: nothing more.\n\nThe calls of the friction are marked *. A relative path reads <outside> when the log cannot tell that the shell was in the work tree, as in a session the owner opened. A path inside the work tree is written as it is, so read the file before you publish it. wf publishes nothing.")
        .arg(
            Arg::new("name")
                .value_name("NAME")
                .required(true)
                .value_parser(parse_with_calls)
                .help("The name friction list gives, such as command:1a2b3c4d"),
        )
        .arg(
            Arg::new("to")
                .long("to")
                .value_name("FILE")
                .required(true)
                .value_parser(clap::value_parser!(PathBuf))
                .help("The file to write. One that exists is left alone and refused"),
        )
        .arg(
            Arg::new("around")
                .long("around")
                .value_name("N")
                .value_parser(clap::value_parser!(usize))
                .default_value("5")
                .help("How many calls to write before and after each call of the friction"),
        )
}

fn parse_with_calls(text: &str) -> Result<FrictionName, String> {
    if counts_no_sessions(text) {
        return Err(format!(
            "{text} counts gathers, check runs, failed gate steps or review findings, not calls of a session, so it has no calls to write out: read it with friction show {text}"
        ));
    }
    text.parse()
        .map_err(|error: crate::NoFrictionName| error.to_string())
}

fn write_sample(asked: &ArgMatches, log: &StateLog, hand: &Hand<'_>) -> anyhow::Result<()> {
    let name = asked
        .get_one::<FrictionName>("name")
        .context("friction sample needs a NAME")?;
    let file = asked
        .get_one::<PathBuf>("to")
        .context("friction sample needs --to FILE")?;
    let around = asked
        .get_one::<usize>("around")
        .context("friction sample needs a number of calls")?;
    let sample = log.sample(name, *around)?.with_context(|| {
        format!(
            "no session has the friction {}: friction list shows every name",
            name.as_str()
        )
    })?;
    write_new("sample", file, &sample.text())?;
    let (sessions, calls) = (sample.sessions(), sample.calls());
    hand.show(
        &format!(
            "wrote {calls} calls from {sessions} sessions to {}: read it before you publish it",
            file.display()
        ),
        &serde_json::json!({
            "name": name.as_str(),
            "file": file,
            "sessions": sessions,
            "calls": calls,
        }),
    )
}

fn write_new(what: &str, file: &Path, text: &str) -> anyhow::Result<()> {
    File::create_new(file)
        .and_then(|mut created| created.write_all(text.as_bytes()))
        .with_context(|| {
            format!(
                "cannot write the {what} to {}: give --to a file that does not exist yet",
                file.display()
            )
        })
}

fn draft() -> Command {
    Command::new("draft")
        .about("Write a draft issue about one friction to a file, for a person to finish")
        .after_help("Reads the whole log. The file holds Markdown: a title, how many judged sessions had the friction, its calls and units, the period those sessions ended in, up to three example calls, the checks, jobs and tools involved, the paths that more than one example shows, and a **Done when**. Its first bullet is the friction compare that must find the friction gone over at least as many judged sessions. Its second is marked REPLACE THIS LINE: write there what the work itself must do.\n\nA check or job is named when a call asked for it or ran its command in the shell, and only when wf knows the session was offered it. The example calls show no more than friction sample does. A session logged twice counts once, as in friction compare.\n\nUnit titles are written as they are, except that an absolute path reads [path], so read the file before you publish it. wf publishes nothing, calls no tracker and adds no unit.")
        .arg(
            Arg::new("name")
                .value_name("NAME")
                .required(true)
                .value_parser(parse_with_calls)
                .help("The name friction list gives, such as command:1a2b3c4d"),
        )
        .arg(
            Arg::new("to")
                .long("to")
                .value_name("FILE")
                .required(true)
                .value_parser(clap::value_parser!(PathBuf))
                .help("The file to write. One that exists is left alone and refused"),
        )
        .arg(
            Arg::new("min-sessions")
                .long("min-sessions")
                .value_name("N")
                .value_parser(clap::value_parser!(NonZeroUsize))
                .default_value("5")
                .help("Refuse a friction seen in fewer sessions than this"),
        )
}

fn write_draft(asked: &ArgMatches, log: &StateLog, hand: &Hand<'_>) -> anyhow::Result<()> {
    let name = asked
        .get_one::<FrictionName>("name")
        .context("friction draft needs a NAME")?;
    let file = asked
        .get_one::<PathBuf>("to")
        .context("friction draft needs --to FILE")?;
    let min_sessions = asked
        .get_one::<NonZeroUsize>("min-sessions")
        .context("friction draft needs a minimum session count")?;
    let draft = log.draft(name, min_sessions.get())?;
    write_new("draft", file, &draft.text())?;
    hand.show(
        &format!(
            "wrote a draft issue to {}: replace its marked line and read it before you publish it",
            file.display()
        ),
        &serde_json::json!({
            "name": name.as_str(),
            "file": file,
            "sessions": draft.sessions(),
            "units": draft.units(),
        }),
    )
}

fn compare() -> Command {
    let period = |name: &'static str, other: &'static str| {
        Arg::new(name)
            .long(name)
            .value_name("FROM..TO")
            .requires(other)
            .conflicts_with_all([BEFORE_BUILD, AFTER_BUILD])
            .value_parser(str::parse::<Period>)
    };
    let build = |name: &'static str, other: &'static str| {
        Arg::new(name)
            .long(name)
            .value_name("BUILD")
            .requires(other)
    };
    Command::new("compare")
        .about("Compare one friction across two periods or two wf builds and say whether it went away")
        .after_help("Each side gives the sessions judged, how many of them had the friction, and the units of those. One call is enough for a session to have it, also where friction list names a shape only from its second call. A session is judged as friction list judges it for that one friction, and only judged sessions count toward --min-sessions. A session logged twice counts once.\n\nThe verdict is \"too few sessions to say\" when either side has fewer than --min-sessions judged sessions, \"gone\" when no judged session after had the friction, and otherwise \"still there\". It says what changed, not why.\n\nIn a period, a session belongs to the side in which it ended, FROM included and TO not. With builds, it belongs to the wf build that began its step, whenever it ran, and sessions of an unknown build are on neither side and counted.\n\nWith --tool, each side also gives the sessions offered that check, job or tool and those that called it, counted as friction offered counts them, sessions and reviews together. It reads \"used\" when a session after called it, and otherwise \"not used\".\n\ndetour:check-rerun-unchanged, empty-input:NAME, gate-failure:NAME and review-finding:NAME count runs, gathers, failed steps and findings, not sessions, and cannot be compared.\n\nWith --json it prints one object: verdict is too_few_sessions_to_say, gone or still_there, before and after each have sessions_judged, sessions and units, and tool.verdict is used or not_used.")
        .arg(
            Arg::new("name")
                .value_name("NAME")
                .required(true)
                .value_parser(parse_friction)
                .help("The name friction list gives, such as command:1a2b3c4d"),
        )
        .arg(period(BEFORE, AFTER).help("The period before the change: two dates or times, such as 2026-12-01..2026-12-08T07:30"))
        .arg(period(AFTER, BEFORE).help("The period after the change, which starts no earlier than the one before ends"))
        .arg(build(BEFORE_BUILD, AFTER_BUILD).help("The wf build before the change, by enough of its first digits to tell it from others"))
        .arg(build(AFTER_BUILD, BEFORE_BUILD).help("The wf build after the change"))
        .group(ArgGroup::new("sides").args([BEFORE, BEFORE_BUILD]).required(true))
        .arg(
            Arg::new("tool")
                .long("tool")
                .value_name("NAME")
                .value_parser(str::parse::<ToolName>)
                .help("The check, job or tool meant to replace the detour. Write check:NAME, job:NAME or tool:NAME when sessions were offered more than one kind of that name"),
        )
        .arg(
            Arg::new("min-sessions")
                .long("min-sessions")
                .value_parser(clap::value_parser!(NonZeroUsize))
                .default_value("8")
                .help("How many judged sessions each side needs for a verdict"),
        )
}

fn asked_to_compare(asked: &ArgMatches) -> anyhow::Result<Asked> {
    let period = |name| asked.get_one::<Period>(name).copied();
    let build = |name| asked.get_one::<String>(name).cloned();
    let sides = match (
        period(BEFORE).zip(period(AFTER)),
        build(BEFORE_BUILD).zip(build(AFTER_BUILD)),
    ) {
        (Some((before, after)), None) => Sides::Periods { before, after },
        (None, Some((before, after))) => Sides::Builds { before, after },
        _ => anyhow::bail!("friction compare needs two periods or two wf builds"),
    };
    Ok(Asked {
        friction: asked
            .get_one::<FrictionName>("name")
            .context("friction compare needs a NAME")?
            .clone(),
        sides,
        tool: asked.get_one::<ToolName>("tool").cloned(),
        min_sessions: asked
            .get_one::<NonZeroUsize>("min-sessions")
            .context("friction compare needs a minimum session count")?
            .get(),
    })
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
        Some(("sent-back", asked)) => {
            let since = since(asked, hand.now())?;
            let found = EverySentBack {
                failed_checks: failed_checks_since(hand, since)?,
                review_findings: review_findings_since(hand, since)?,
            };
            return hand.show(&found.human(), &serde_json::to_value(&found)?);
        }
        _ => {}
    }
    if let Some(name) = asked_to_show(matches).filter(|name| Kind::ReviewFinding.names(name)) {
        let found = review_findings_since(hand, None)?;
        let shown = found.named(name).with_context(|| {
            format!("no friction is named {name}: friction sent-back shows the name of every review-finding that recurs")
        })?;
        return hand.show(&shown.human(), &serde_json::to_value(shown)?);
    }
    if let Some(name) = asked_to_show(matches).filter(|name| Kind::GateFailure.names(name)) {
        let found = failed_checks_since(hand, None)?;
        let shown = found.named(name).with_context(|| {
            format!("no friction is named {name}: friction sent-back shows the name of every gate-failure")
        })?;
        return hand.show(&shown.human(), &serde_json::to_value(shown)?);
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
        Some(("show", _)) => {
            let name = asked_to_show(matches).context("friction show needs a NAME")?;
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
        Some(("sample", asked)) => write_sample(asked, &log, hand),
        Some(("draft", asked)) => write_draft(asked, &log, hand),
        Some(("compare", asked)) => {
            let found = log.compare(&asked_to_compare(asked)?, &owner_jobs)?;
            hand.show(&found.human(), &serde_json::to_value(&found)?)
        }
        _ => {
            anyhow::bail!(
                "friction needs list, shared, news, offered, sent-back, show, sample, draft or compare"
            )
        }
    }
}

fn asked_to_show(matches: &ArgMatches) -> Option<&String> {
    match matches.subcommand() {
        Some(("show", asked)) => asked.get_one("name"),
        _ => None,
    }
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

#[derive(Serialize)]
struct EverySentBack {
    #[serde(flatten)]
    failed_checks: SentBack,
    review_findings: ReviewFindings,
}

impl EverySentBack {
    fn human(&self) -> String {
        format!(
            "{}\n\n{}",
            self.failed_checks.human().trim_end(),
            self.review_findings.human()
        )
    }
}

fn failed_checks_since(hand: &Hand<'_>, since: Option<Timestamp>) -> anyhow::Result<SentBack> {
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    sent_back(&lane::failed_check_steps(store.sql()?)?, since)
}

fn review_findings_since(
    hand: &Hand<'_>,
    since: Option<Timestamp>,
) -> anyhow::Result<ReviewFindings> {
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    review_findings(&lane::fixes_asked(store.sql()?)?, since)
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
    use super::{OWNER_JOB, asked_to_compare, command};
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
