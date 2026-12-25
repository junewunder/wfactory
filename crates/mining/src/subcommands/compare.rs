use std::num::NonZeroUsize;

use anyhow::Context;
use clap::{Arg, ArgGroup, ArgMatches, Command};
use wf::Hand;

use crate::calls::StateLog;
use crate::command::Subcommand;
use crate::comparison::{Asked, Period, Sides, ToolName, parse_friction};
use crate::count::FrictionName;
use crate::picked::{picked_calls, sessions_arg};

const BEFORE: &str = "before";
const AFTER: &str = "after";
const BEFORE_BUILD: &str = "before-build";
const AFTER_BUILD: &str = "after-build";

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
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
        .after_help("Each side gives the sessions judged, how many of them had the friction, and the units of those. One call is enough for a session to have it, also where friction list names a shape only from its second call. A session is judged as friction list judges it for that one friction, and only judged sessions count toward --min-sessions. A session logged twice counts once.\n\nThe verdict is \"too few sessions to say\" when either side has fewer than --min-sessions judged sessions, \"gone\" when no judged session after had the friction, and otherwise \"still there\". It says what changed, not why.\n\nIn a period, a session belongs to the side in which it ended, FROM included and TO not. With builds, it belongs to the wf build that began its step, whenever it ran, and sessions of an unknown build, such as those someone opened, are on neither side and counted.\n\nWith --tool, each side also gives the sessions offered that check, job or tool and those that called it, counted as friction offered counts them, sessions and reviews together. It reads \"used\" when a session after called it, and otherwise \"not used\".\n\ndetour:check-rerun-unchanged, empty-input:NAME, gate-failure:NAME and review-finding:NAME count runs, gathers, failed steps and findings, not sessions, and cannot be compared.\n\nWith --json it prints one object: verdict is too_few_sessions_to_say, gone or still_there, before and after each have sessions_judged, sessions and units, and tool.verdict is used or not_used.")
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
        .arg(sessions_arg())
}

fn run(asked: &ArgMatches, owner_jobs: &[String], hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let log = StateLog::open(hand.state_dir())?;
    let found = log.compare_in(
        &picked_calls(asked, &log, None, owner_jobs, hand)?,
        &asked_to_compare(asked)?,
    )?;
    hand.show(&found.human(), &serde_json::to_value(&found)?)
}

pub fn asked_to_compare(asked: &ArgMatches) -> anyhow::Result<Asked> {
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
