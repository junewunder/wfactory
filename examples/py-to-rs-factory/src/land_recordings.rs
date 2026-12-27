use serde::{Deserialize, Serialize};
use wf::{
    Ask, Check, Cx, Factory, HowItRan, Outcome, Rebase, Run, Said, Script, SignedDuration, Stop,
    Unit, Verdict, WorkerChoice,
};

use crate::committed::Committed;
use crate::port::{shown, start_again_at, this_factory};
use crate::record::{AS_BEFORE, NOT_ALL_RECORDED, RECORDED};

pub const KIND: &str = "recordings";

const HANDS_IN: &str = "hands-in-what-was-recorded";
const HAND_IN: &str =
    r#"eval "$WF_SUBMIT --outcome done --report 'Written by the record command, with no model.'""#;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Payload {
    pub functions: Vec<String>,
}

pub fn register(factory: Factory) -> Factory {
    factory
        .program_with_lander(KIND, land_recordings)
        .named_worker(
            HANDS_IN,
            Script {
                command: ["sh", "-c", HAND_IN].map(String::from).to_vec(),
            },
        )
}

fn land_recordings(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let Payload { functions } = unit.payload()?;
    let mut workspace = cx.workspace()?;
    let (Rebase::Onto { onto: tip, .. } | Rebase::Conflict { onto: tip }) =
        cx.rebase_onto_tip(&workspace)?;
    let ran = cx.run(&workspace, start_again_at(&tip))?;
    if !ran.succeeded() {
        return Ok(Outcome::HandedBack {
            why: format!("the work tree could not start again at {tip}: {}", ran.how),
        });
    }
    workspace.head.clone_from(&tip);
    workspace.base = tip;

    let ran = cx.run(&workspace, record(&functions)?)?;
    let all_or_some = [0, i32::from(NOT_ALL_RECORDED)].map(|code| HowItRan::Exited { code });
    if !all_or_some.contains(&ran.how) {
        return Ok(Outcome::HandedBack {
            why: format!("the functions were not recorded: {}", ran.how),
        });
    }
    let wrote = cx.observe(&workspace, "what was recorded", |workspace| {
        Committed::landed(workspace)
            .git(&["status", "--porcelain", "--", RECORDED])
            .map_err(shown)
    })?;
    if wrote.is_empty() {
        return Ok(Outcome::finished(format!(
            "no recording changed:\n{}",
            ran.output_tail()?
        )));
    }

    let candidate = match cx.session(&workspace, &hand_in())? {
        Said::Done { candidate, .. } => candidate,
        other => {
            return Ok(Outcome::HandedBack {
                why: format!("the recordings were not handed in: {other:?}"),
            });
        }
    };
    let gate = [Check::may_change([format!("{RECORDED}/*")])?];
    match cx.check(&workspace, &candidate, &gate)? {
        Verdict::Pass(checked) => Ok(Outcome::HandedOff(cx.hand_off(&workspace, checked, &gate)?)),
        Verdict::Fail(findings) => Ok(Outcome::Cant {
            why: findings.to_string(),
        }),
        Verdict::NoVerdict { check, why } => Ok(Outcome::HandedBack {
            why: format!("{check} gave no verdict: {why}"),
        }),
    }
}

fn record(functions: &[String]) -> Result<Run, Stop> {
    let mut command = vec![this_factory()?, String::from("record")];
    command.extend_from_slice(functions);
    command.extend(["--recorded", RECORDED].map(String::from));
    command.push(format!("--{AS_BEFORE}"));
    Ok(Run {
        name: String::from("record"),
        command,
        time_limit: SignedDuration::from_mins(60),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    })
}

fn hand_in() -> Ask {
    Ask {
        prompt: format!(
            "The record command wrote its files under {RECORDED} in this work tree. Change nothing and submit done."
        ),
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: Vec::new(),
        may_start: Vec::new(),
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: Some(WorkerChoice {
            name: Some(String::from(HANDS_IN)),
            ..WorkerChoice::default()
        }),
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    }
}
