use std::collections::BTreeSet;
use std::path::Path;

use failures::{Verdict, verdict};
use lane::{RUN_CHECK_TOOL, shell_join};
use repo_checks::{Kind, kind_of_check_run_by};
use serde::{Deserialize, Serialize};

use super::kept::KeptForSession;
use super::{Answer, CallEnd, Event, Handler, Moment, StateDir};
use crate::hand::Hand;
use crate::report::shell::{Ran, ToldByAPipe, only_reads, program_named, told_by_pipes};

pub const NAME: &str = "a failure a pipe hid";
pub const HANDLER: Handler = Handler::WithoutStore(tell_the_agent);
const DIR: &str = "unknown-results";
const SHOWN_CHARS: usize = 120;
const CARGO: &str = "cargo";
const ONLY_BUILDS: &str = "--no-run";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaysItPassed {
    ByItsTests,
    ByBeingBuilt,
    ByPrintingAnything,
    InNoWayKnown,
}

struct CheckRun {
    command: String,
    offered_as: Option<String>,
    exit_given_instead_by: Option<String>,
    says_it_passed: SaysItPassed,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Told {
    a_result_is_unknown: bool,
}

fn piped_call(event: &Event) -> Option<(&str, String)> {
    let Moment::AfterTool { call, ended } = &event.moment else {
        return None;
    };
    let command = event.app.shell_command(call)?;
    if !command.contains('|') || event.app.how_it_ended(call, ended) != CallEnd::Succeeded {
        return None;
    }
    Some((command, event.app.printed(ended)?))
}

pub fn concerns(event: &Event, _: &StateDir) -> bool {
    piped_call(event).is_some_and(|(command, _)| {
        told_by_pipes(command, &event.folder).iter().any(|told| {
            let ran = &told.ran_in.ran;
            let args: Vec<&str> = ran.args.iter().map(String::as_str).collect();
            told.exit_given_instead_by.is_some() && !only_reads(&ran.program, &args)
        })
    })
}

fn tell_the_agent(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let Some((command, printed)) = piped_call(event) else {
        return Ok(Answer::Nothing);
    };
    let checks = checks_run(told_by_pipes(command, &event.folder), event, hand);
    let hidden: Vec<&CheckRun> = checks
        .iter()
        .filter(|check| check.exit_given_instead_by.is_some())
        .collect();
    let Some(given_by) = hidden
        .iter()
        .find_map(|check| check.exit_given_instead_by.as_deref())
    else {
        return Ok(Answer::Nothing);
    };
    let read = verdict(printed.as_bytes())?;
    if let Some(Verdict::Failed { failures }) = read {
        return Ok(Answer::ForAgent(failed(&checks, failures, given_by)));
    }
    let is_blank = printed.trim().is_empty();
    let unknown: Vec<&CheckRun> = hidden
        .into_iter()
        .filter(|check| check.says_it_passed.is_missing_from(read, is_blank))
        .collect();
    if unknown.is_empty() || event.session.is_empty() || !is_the_first_unknown(event, hand)? {
        return Ok(Answer::Nothing);
    }
    Ok(Answer::ForAgent(result_unknown(&unknown, given_by)))
}

fn checks_run(told: Vec<ToldByAPipe>, event: &Event, hand: &Hand<'_, ()>) -> Vec<CheckRun> {
    let mut checks: Vec<CheckRun> = Vec::new();
    let mut is_inside_an_offered_one = false;
    for ToldByAPipe {
        ran_in,
        is_held_by_another,
        exit_given_instead_by,
    } in told
    {
        if is_held_by_another && is_inside_an_offered_one {
            continue;
        }
        let ran = &ran_in.ran;
        let offered_as = offered_as(ran, ran_in.folder.as_deref(), event, hand);
        if !is_held_by_another {
            is_inside_an_offered_one = offered_as.is_some();
        }
        let words: Vec<String> = std::iter::once(&ran_in.program_as_typed)
            .chain(&ran.args)
            .cloned()
            .collect();
        let kind = kind_of_check_run_by(&words).filter(|_| !holds_a_script(ran));
        if kind.is_none() && offered_as.is_none() {
            continue;
        }
        checks.push(CheckRun {
            command: in_short(&shell_join(&words)),
            says_it_passed: SaysItPassed::of(ran, kind, offered_as.is_some()),
            offered_as,
            exit_given_instead_by,
        });
    }
    checks
}

fn holds_a_script(ran: &Ran) -> bool {
    ["sh", "bash", "zsh", "dash"].contains(&ran.program.as_str())
        && ran
            .args
            .iter()
            .any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.ends_with('c'))
}

fn offered_as(
    ran: &Ran,
    folder: Option<&Path>,
    event: &Event,
    hand: &Hand<'_, ()>,
) -> Option<String> {
    if event.step.is_some() {
        return None;
    }
    let mut same = hand.operator_checks().iter().filter(|check| {
        check
            .run
            .command
            .split_first()
            .is_some_and(|(program, args)| {
                program_named(program) == ran.program && args == ran.args
            })
    });
    let check = same.next()?;
    let runs_at = hand.root().ok()?.canonicalize().ok()?;
    let ran_at = folder?.canonicalize().ok()?;
    (runs_at == ran_at).then(|| check.run.name.clone())
}

impl SaysItPassed {
    fn of(ran: &Ran, kind: Option<Kind>, is_offered: bool) -> SaysItPassed {
        let subcommand = ran
            .args
            .iter()
            .find(|arg| !arg.starts_with(['-', '+']))
            .filter(|_| ran.program == CARGO);
        match subcommand.map(String::as_str) {
            Some("test") if !ran.args.iter().any(|arg| arg == ONLY_BUILDS) => {
                SaysItPassed::ByItsTests
            }
            Some("test" | "build" | "check" | "clippy") => SaysItPassed::ByBeingBuilt,
            _ if kind == Some(Kind::Tests) || is_offered => SaysItPassed::ByPrintingAnything,
            _ => SaysItPassed::InNoWayKnown,
        }
    }

    fn is_missing_from(self, read: Option<Verdict>, is_blank: bool) -> bool {
        match self {
            SaysItPassed::ByItsTests => read != Some(Verdict::TestsPassed),
            SaysItPassed::ByBeingBuilt => read.is_none(),
            SaysItPassed::ByPrintingAnything => is_blank,
            SaysItPassed::InNoWayKnown => false,
        }
    }
}

fn is_the_first_unknown(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<bool> {
    let kept = KeptForSession::in_folder(hand.state_dir(), DIR, &event.session);
    let _locked = kept.lock()?;
    let told: Told = kept.read().unwrap_or_default();
    if told.a_result_is_unknown {
        return Ok(false);
    }
    let told = Told {
        a_result_is_unknown: true,
    };
    kept.write(&told, hand.now())?;
    Ok(true)
}

fn failed(checks: &[CheckRun], failures: Option<u64>, given_by: &str) -> String {
    let which = match checks {
        [_] => "The check failed",
        _ => "A check failed",
    };
    let shows = match failures {
        Some(1) => String::from("shows 1 failure"),
        Some(several) => format!("shows {several} failures"),
        None => String::from("says so"),
    };
    let mut said = format!(
        "{which}, though this call came back as a success: the output of {} {shows}. The exit code of a pipe is that of its last program, here `{given_by}`, and not of the check.",
        commands(checks)
    );
    let offered: BTreeSet<&str> = checks
        .iter()
        .filter_map(|check| check.offered_as.as_deref())
        .collect();
    for name in offered {
        said.push_str(&format!(
            " The factory offers check {name:?}: {RUN_CHECK_TOOL} with check {name:?} tells how it ended and what failed."
        ));
    }
    said
}

fn result_unknown(checks: &[&CheckRun], given_by: &str) -> String {
    let run_it = checks
        .iter()
        .find_map(|check| check.offered_as.as_deref())
        .map_or_else(String::new, |name| {
            format!(", so call {RUN_CHECK_TOOL} with check {name:?} to learn it")
        });
    format!(
        "The result of {} is unknown: what the pipe left of the output says neither that it passed nor that it failed, and the exit code is that of `{given_by}`, the last program of the pipe{run_it}.",
        commands(checks.iter().copied())
    )
}

fn commands<'a>(checks: impl IntoIterator<Item = &'a CheckRun>) -> String {
    let mut shown: Vec<String> = Vec::new();
    for check in checks {
        let command = format!("`{}`", check.command);
        if !shown.contains(&command) {
            shown.push(command);
        }
    }
    shown.join(" and ")
}

fn in_short(command: &str) -> String {
    match command.char_indices().nth(SHOWN_CHARS) {
        Some((end, _)) => format!("{}…", &command[..end]),
        None => command.to_owned(),
    }
}
