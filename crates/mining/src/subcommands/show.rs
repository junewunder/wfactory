use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use wf::Hand;

use super::sent_back::{failed_checks_since, review_findings_since};
use crate::command::{InThisFactory, Subcommand};
use crate::friction::{Kind, friction_and_the_everyday};
use crate::picked::{picked_calls, sessions_arg};

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
    Command::new("show")
        .about("Show one friction record over the whole history, with up to five examples for recurring calls, gate failures and review findings")
        .arg(
            Arg::new("name")
                .value_name("NAME")
                .required(true)
                .help("The name friction list gives, such as command:1a2b3c4d"),
        )
        .arg(sessions_arg())
}

fn run(asked: &ArgMatches, here: &InThisFactory, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let name = asked
        .get_one::<String>("name")
        .context("friction show needs a NAME")?;
    if Kind::ReviewFinding.names(name) {
        let found = review_findings_since(hand, None)?;
        let shown = found.named(name).with_context(|| {
            format!("no friction is named {name}: friction sent-back shows the name of every review-finding that recurs")
        })?;
        return hand.show(&shown.human(), &serde_json::to_value(shown)?);
    }
    if Kind::GateFailure.names(name) {
        let found = failed_checks_since(hand, None)?;
        let shown = found.named(name).with_context(|| {
            format!("no friction is named {name}: friction sent-back shows the name of every gate-failure")
        })?;
        return hand.show(&shown.human(), &serde_json::to_value(shown)?);
    }
    let log = here.log(hand)?;
    let found =
        friction_and_the_everyday(&picked_calls(asked, &log, None, &here.owner_jobs, hand)?);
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
