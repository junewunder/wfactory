use jiff::Timestamp;
use jobs::{Job, Jobs};
use lane::{MemberTag, STACK_GATE_TAG};
use machines::Machine;
use machines::job::State;
use os::Os;
use serde::{Deserialize, Serialize};
use store::Store;
use strum::IntoEnumIterator;
use tracker::{Acting, Runs, STACK_LANDER_SEAT};

use crate::on_machine::Heard;
use crate::output::Render;
use crate::up::local_time;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merging {
    pub run: Option<i64>,
    pub keeps_one: bool,
    pub runs: bool,
    pub outside_the_run: bool,
    pub gate_since: Option<Timestamp>,
}

impl Merging {
    pub fn read(
        store: &mut Store,
        os: &dyn Os,
        branch: &str,
        now: Timestamp,
    ) -> anyhow::Result<Merging> {
        let run = Runs::new(store).open_run()?;
        let mut jobs = Jobs::new(store, os);
        let going = still_going(&mut jobs, now)?;
        let of_a_run = going.iter().any(is_a_kept_stack_lander);
        let holds = !lane::stack_lander_gone(store.state_dir(), branch)?;
        let runs = of_a_run || holds;
        Ok(Merging {
            run: run.as_ref().map(|run| run.id.0),
            keeps_one: run.is_some_and(|run| run.stack_lander),
            runs,
            outside_the_run: holds && !of_a_run,
            gate_since: going
                .iter()
                .filter(|job| runs && has_tag(job, |tag| tag.starts_with(STACK_GATE_TAG)))
                .map(|job| job.launched_at)
                .min(),
        })
    }

    pub fn is_here(&self) -> bool {
        self.keeps_one || self.runs
    }

    pub fn waited_for(&self, name: &str) -> String {
        if self.outside_the_run {
            format!(
                "waiting for the stack lander on {name} to end: no run started it, so it ends once it has removed its build files, or, if it was started by hand, once it is stopped there"
            )
        } else if let Some(since) = self.gate_since {
            format!(
                "waiting for the stack lander on {name} to end: the gate it runs since {} goes on, and what it passes lands",
                local_time(since)
            )
        } else {
            format!("waiting for the stack lander on {name} to end")
        }
    }
}

fn has_tag(job: &Job, is: impl Fn(&str) -> bool) -> bool {
    job.tag.as_deref().is_some_and(is)
}

fn is_a_kept_stack_lander(job: &Job) -> bool {
    has_tag(job, |tag| {
        MemberTag::parse(tag).is_some_and(|member| member.seat == STACK_LANDER_SEAT)
    })
}

fn still_going(jobs: &mut Jobs<'_>, now: Timestamp) -> anyhow::Result<Vec<Job>> {
    let mut going = Vec::new();
    for state in State::iter().filter(|state| !state.is_final()) {
        for job in jobs.list(Some(state))? {
            let merges = is_a_kept_stack_lander(&job)
                || has_tag(&job, |tag| tag.starts_with(STACK_GATE_TAG));
            if merges {
                going.push(jobs.observe(job.id, now)?);
            }
        }
    }
    going.retain(|job| !job.state.is_final());
    Ok(going)
}

impl Render for Merging {
    fn human(&self) -> String {
        let run = match self.run {
            None => String::from("no run is open here"),
            Some(run) if self.keeps_one => format!("run {run} keeps the stack lander"),
            Some(run) => format!("run {run} keeps no stack lander"),
        };
        let at_work = match (self.runs, self.gate_since) {
            (false, _) => String::from("none runs on this machine"),
            (true, None) => String::from("one runs on this machine"),
            (true, Some(since)) => format!(
                "one runs on this machine, with a gate since {}",
                local_time(since)
            ),
        };
        let then = match (self.keeps_one, self.runs, self.outside_the_run) {
            (_, true, true) => ". No run started it: if it was started by hand, stop it by hand",
            (false, true, false) => ". It ends once that gate has landed what it passes",
            _ => "",
        };
        format!("{run}, and {at_work}{then}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Look,
    Stop,
}

impl Asked {
    pub fn words(self, acting: &Acting, to: &str) -> Vec<String> {
        let why = match acting.reason().trim() {
            "" => format!("{to} merges from now on"),
            why => why.to_owned(),
        };
        let mut words = vec![
            format!("--by={}", acting.name()),
            String::from("--json"),
            String::from("stop-merging"),
            format!("--note={why}"),
        ];
        if self == Asked::Look {
            words.push(String::from("--dry-run"));
        }
        words
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Said(Merging),
    NoAnswer { why: String },
}

impl Answer {
    pub fn of(name: &str, heard: Heard) -> anyhow::Result<Answer> {
        Ok(match heard {
            Heard::NoAnswer { why } => Answer::NoAnswer { why },
            Heard::Said(said) => Answer::Said(serde_json::from_slice(&said).map_err(|error| {
                anyhow::anyhow!(
                    "{name} answered stop-merging with something else than its state: {error}"
                )
            })?),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FromWas {
    Ended,
    Idle,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergesHere {
    pub machine: String,
    pub run: i64,
    pub from: String,
    pub from_was: FromWas,
}

impl Render for MergesHere {
    fn human(&self) -> String {
        let MergesHere {
            machine, run, from, ..
        } = self;
        let before = match self.from_was {
            FromWas::Ended => format!("the stack lander on {from} has ended"),
            FromWas::Idle => format!("no stack lander was left on {from}"),
            FromWas::Off => format!(
                "{from} did not answer and was taken to be off for good. If it comes back with its run, run stop-merging there"
            ),
        };
        format!("{machine} merges now: run {run} keeps the stack lander, and it runs. {before}")
    }
}

#[cfg(test)]
mod tests {
    use super::{Answer, Merging};
    use crate::on_machine::Heard;

    #[test]
    fn an_answer_that_is_not_the_state_of_a_stack_lander_is_an_error_and_no_silence() {
        let said = Merging {
            run: Some(3),
            keeps_one: true,
            runs: true,
            outside_the_run: false,
            gate_since: Some(jiff::Timestamp::UNIX_EPOCH),
        };
        let printed = serde_json::to_vec(&said).unwrap();
        let heard = Answer::of("den", Heard::Said(printed)).unwrap();
        assert_eq!(heard, Answer::Said(said));
        for other in ["", "welcome", "{\"no_state\": 1}"] {
            let refused = Answer::of("den", Heard::Said(other.into())).unwrap_err();
            assert!(refused.to_string().contains("den answered"), "{refused}");
        }
    }
}
