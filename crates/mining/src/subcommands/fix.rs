use std::num::NonZeroUsize;
use std::path::PathBuf;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use store::Store;
use wf::Hand;

use crate::check_reruns::CHECK_RERUN_UNCHANGED;
use crate::command::{InThisFactory, Subcommand};
use crate::count::FrictionName;
use crate::fix::{Fix, MARK};
use crate::friction::{Kind, name_of};
use crate::picked::{picked_calls, sessions_arg};
use crate::shared_fixes::shared_fixes;

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
    Command::new("fix")
        .about("Draft the check, guard, guide, job or tool that would end one friction, with its evidence beside it")
        .after_help("Writes two new files to the directory and nothing anywhere else: the draft, and its evidence in a file whose name ends in -evidence.md. A check, a guard and a tool are Rust that declares them in a factory. A guide is a Markdown file for guides/. For a job it names the command and leaves out the lines that declare it.\n\nWhich kind of fix it is follows from the kind of friction, and the evidence says why and what it would be otherwise. A guard is drafted only for a call that keeps failing, when the calls share a shell command and one call worked next in most sessions. It is then asked about every past shell call. The evidence counts the calls it would have refused, and how many of those had worked. When one had worked in more than half of the sessions that recorded how a refused call ended, the draft is a guide and the evidence says why. It is also a guide when the guard would not have refused the failed calls themselves in most of their sessions. The log keeps no results of calls, so only sessions someone opened record that.\n\nA part that a person must write begins with REPLACE THIS and a colon. This repository's gate refuses a file that still holds one.\n\nAn empty-input, gate-failure, review-finding, shared-fix and detour:check-rerun-unchanged count units, and --min-sessions is then the fewest units. A shared-fix is looked for in the units in flight now.\n\nThe example calls show no more than friction sample does. A command in a draft that holds a word they would hide, the call that worked next included, is marked and left to friction show NAME. Messages, findings and paths inside the work tree are written as they are, so read both files before you publish them.")
        .arg(
            Arg::new("name")
                .value_name("NAME")
                .required(true)
                .help("The name friction list, shared or sent-back gives, such as call-failure:1a2b3c4d"),
        )
        .arg(
            Arg::new("to")
                .long("to")
                .value_name("DIR")
                .required(true)
                .value_parser(clap::value_parser!(PathBuf))
                .help("The directory to write to, made if only it is missing. A file that exists in it is left alone and refused"),
        )
        .arg(
            Arg::new("min-sessions")
                .long("min-sessions")
                .value_name("N")
                .value_parser(clap::value_parser!(NonZeroUsize))
                .default_value("5")
                .help("Refuse a friction seen in fewer sessions than this"),
        )
        .arg(sessions_arg())
}

fn run(asked: &ArgMatches, here: &InThisFactory, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let name = asked
        .get_one::<String>("name")
        .context("friction fix needs a NAME")?;
    let folder = asked
        .get_one::<PathBuf>("to")
        .context("friction fix needs --to DIR")?;
    let min = asked
        .get_one::<NonZeroUsize>("min-sessions")
        .context("friction fix needs a minimum session count")?
        .get();
    let fix = drafted(name, min, asked, here, hand)?;
    let written = fix.write_to(folder)?;
    let to_do = if fix.piece().contains(MARK) {
        format!("replace each part marked {MARK} and ")
    } else {
        String::new()
    };
    hand.show(
        &format!(
            "drafted a {} in {}, with its evidence in {}: {to_do}read both before you use them\n{}",
            fix.remedy(),
            written.piece.display(),
            written.evidence.display(),
            fix.why()
        ),
        &serde_json::json!({
            "name": fix.name(),
            "fix": fix.remedy(),
            "why": fix.why(),
            "otherwise": fix.otherwise(),
            "guard_would_have_refused": fix.refused(),
            "piece": written.piece,
            "evidence": written.evidence,
        }),
    )
}

fn drafted(
    name: &str,
    min: usize,
    asked: &ArgMatches,
    here: &InThisFactory,
    hand: &mut Hand<'_>,
) -> anyhow::Result<Fix> {
    if Kind::ReviewFinding.names(name) || Kind::GateFailure.names(name) {
        let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
        return if Kind::ReviewFinding.names(name) {
            Fix::of_review_finding(&lane::fixes_asked(store.sql()?)?, name, min)
        } else {
            Fix::of_gate_failure(&lane::failed_check_steps(store.sql()?)?, name, min)
        };
    }
    if Kind::SharedFix.names(name) {
        let units = hand.tracker().list(None)?;
        let found = shared_fixes(hand.root()?, hand.state_dir(), &units, None)?;
        let found = found
            .shared
            .iter()
            .find(|shared| shared.name == name)
            .with_context(|| {
                format!("no units in flight share the fix {name}: friction shared shows every name")
            })?;
        return Fix::of_shared_fix(found, hand.now(), min);
    }
    let log = here.log(hand)?;
    let calls = picked_calls(asked, &log, None, &[], hand)?;
    if Kind::EmptyInput.names(name) {
        return Fix::of_empty_input(&calls, name, min);
    }
    if name == name_of(Kind::Detour, CHECK_RERUN_UNCHANGED) {
        return Fix::of_check_reruns(&calls, min);
    }
    Fix::of_calls(
        &calls.each_session_once(),
        &name.parse::<FrictionName>()?,
        min,
    )
}
