#[cfg(test)]
mod tests;

use std::path::Path;

use experiments::{Record, Records};
use mining::{Calls, Friction, StateLog};
use wf::anyhow::{self, Result};
use wf::{Gh, Hand, SignedDuration, Timestamp};

use crate::propose::{Draft, Ended, PROPOSALS, Proposals};

pub const FUNCTION: &str = "propose-experiments";
pub const EVERY: SignedDuration = SignedDuration::from_hours(24);
const FEWEST_SESSIONS: usize = 5;
const FEWEST_UNITS: usize = 3;

struct Proposing<'a> {
    proposals: Proposals,
    gh: &'a Gh,
    root: &'a Path,
    repository: fn(&Path) -> Result<String, String>,
    state_dir: &'a Path,
    now: Timestamp,
}

pub fn propose(hand: &mut Hand<'_>) -> Result<()> {
    let said = Proposing {
        proposals: PROPOSALS,
        gh: &crate::github(),
        root: hand.root()?,
        repository: crate::QUEUE.repository,
        state_dir: hand.state_dir(),
        now: hand.now(),
    }
    .for_the_most_widespread_friction()?;
    tracing::info!(name: "friction.weighed_for_experiment", said, "friction.weighed_for_experiment");
    hand.say(&said)
}

impl Proposing<'_> {
    fn for_the_most_widespread_friction(&self) -> Result<String> {
        if let Some(why) = self.proposals.why_off() {
            return Ok(why.to_owned());
        }
        let calls = StateLog::open(self.state_dir)?.each_session_once()?;
        let most_widespread_first = mining::friction(&calls).friction;
        let recurring: Vec<&Friction> = most_widespread_first
            .iter()
            .filter(|it| it.sessions >= FEWEST_SESSIONS && it.units >= FEWEST_UNITS)
            .collect();
        if recurring.is_empty() {
            return Ok(below_the_floor(most_widespread_first.first()));
        }
        let experiments = Records::of_checkout(self.root).all()?;
        let mut said = Vec::new();
        let mut untargeted = Vec::new();
        for friction in recurring {
            match targeting(&experiments, friction) {
                Some(experiment) => said.push(format!(
                    "{}: {} already targets it",
                    friction.name,
                    experiment.title()
                )),
                None => untargeted.push(friction),
            }
        }
        if untargeted.is_empty() {
            said.push(String::from("no other friction is left to propose"));
            return Ok(said.join("\n"));
        }
        let repo = (self.repository)(self.root).map_err(anyhow::Error::msg)?;
        let tried = self.proposals.file_first_new(
            self.gh,
            self.root,
            &repo,
            self.state_dir,
            untargeted
                .into_iter()
                .map(|friction| drafted(&calls, friction, &repo)),
            self.now,
        )?;
        said.extend(tried.passed_over);
        said.push(match tried.ended {
            Ended::Filed { url } => format!("proposed {url}"),
            Ended::NoneLeft => String::from("no other friction is left to propose"),
            Ended::AtTheCap { why } => why,
        });
        Ok(said.join("\n"))
    }
}

fn below_the_floor(most_widespread: Option<&Friction>) -> String {
    let largest = most_widespread.map_or_else(
        || String::from("the log holds none"),
        |it| {
            format!(
                "the most widespread, {}, has sessions: {}, units: {}",
                it.name, it.sessions, it.units
            )
        },
    );
    format!(
        "no friction was seen in at least {FEWEST_SESSIONS} sessions and {FEWEST_UNITS} units: {largest}"
    )
}

fn targeting<'a>(experiments: &'a [Record], friction: &Friction) -> Option<&'a Record> {
    experiments
        .iter()
        .find(|experiment| experiment.friction.as_deref() == Some(friction.name.as_str()))
}

fn drafted(calls: &Calls, friction: &Friction, repo: &str) -> Result<Draft> {
    let draft = mining::Draft::of(calls, &friction.name.parse()?, FEWEST_SESSIONS)?;
    Ok(Draft::new(
        draft.title(),
        format!("{}\n{}\n", draft.body(), opens(&friction.name, repo)),
        friction.name.clone(),
    ))
}

fn opens(friction: &str, repo: &str) -> String {
    format!(
        "To open the experiment, with this issue's number as N: `experiment new --name reduce-{friction} --goal {repo}#N --from-friction {friction}`"
    )
}
