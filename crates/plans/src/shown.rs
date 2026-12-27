use std::fmt::Write;
use std::path::Path;

use jiff::Timestamp;
use serde::Serialize;
use wf::Hand;

use crate::check_history::{AtTheTip, CheckHistory};
use crate::on_github::OnGithub;
use crate::plan::{DoneWhen, Judged, Plan};
use crate::tip::{Tip, short};

const RUN_CHECK: &str = "run-check";
const EVEN_IF_IT_PASSED: &str = "--restart";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stands {
    Done,
    NotDone,
    NotChecked,
    NotKnown,
}

impl Stands {
    pub fn words(self) -> &'static str {
        match self {
            Stands::Done => "done",
            Stands::NotDone => "not done",
            Stands::NotChecked => "not checked",
            Stands::NotKnown => "not known",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShownStep {
    pub number: usize,
    pub title: String,
    pub stands: Stands,
    pub why: String,
    pub since: Option<Timestamp>,
    pub since_commit: Option<String>,
    pub run: Option<String>,
    pub waits_for: Vec<usize>,
    pub can_start: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shown {
    pub goal: String,
    pub commit: String,
    pub judged_on: String,
    pub steps: Vec<ShownStep>,
}

struct Looked {
    stands: Stands,
    why: String,
    since: Option<(Timestamp, String)>,
    run: Option<String>,
}

impl Looked {
    fn plain(stands: Stands, why: impl Into<String>) -> Looked {
        Looked {
            stands,
            why: why.into(),
            since: None,
            run: None,
        }
    }
}

impl Shown {
    pub fn of(plan: Plan, hand: &mut Hand<'_>) -> anyhow::Result<Shown> {
        let repo = hand.default_branch()?;
        let tip = Tip::of(&repo)?;
        let mut checks = CheckHistory::new(&tip, &repo.root, hand.operator_checks().to_vec());
        let mut github = OnGithub::new(hand.gh(), &repo.root, hand.state_dir());
        let mut steps: Vec<ShownStep> = Vec::new();
        for step in plan.steps {
            let looked = match step.judged {
                Judged::ByHand(Some(said)) => Looked::plain(
                    Stands::Done,
                    format!("{} said so on {}", said.who, said.when),
                ),
                Judged::ByHand(None) => Looked::plain(
                    Stands::NotDone,
                    "only a person can judge it, and nobody has said it is done",
                ),
                Judged::By(DoneWhen::Path(path)) => path_there(&tip, &repo.root, &path)?,
                Judged::By(DoneWhen::Closed(number)) => closed(&mut github, number),
                Judged::By(DoneWhen::Merged(number)) => merged(&mut github, number),
                Judged::By(DoneWhen::Check(name)) => {
                    checked(checks.at_the_tip(hand, &name)?, &name, &tip)?
                }
            };
            let waits_for: Vec<usize> = step
                .needs
                .iter()
                .filter_map(|needed| steps.get(*needed))
                .filter(|needed| needed.stands != Stands::Done)
                .map(|needed| needed.number)
                .collect();
            let (since, since_commit) = looked.since.unzip();
            steps.push(ShownStep {
                number: steps.len() + 1,
                title: step.title,
                can_start: looked.stands == Stands::NotDone && waits_for.is_empty(),
                stands: looked.stands,
                why: looked.why,
                since,
                since_commit,
                run: looked.run,
                waits_for,
            });
        }
        Ok(Shown {
            goal: plan.goal,
            judged_on: tip.words,
            commit: tip.commit,
            steps,
        })
    }

    pub fn human(&self) -> String {
        let mut text = format!("{}\nJudged on {}.\n", self.goal, self.judged_on);
        for step in &self.steps {
            let _ = write!(
                text,
                "\n{}. {}: {}\n   {}.",
                step.number,
                step.title,
                step.stands.words(),
                step.why
            );
            if let Some(run) = &step.run {
                let _ = write!(
                    text,
                    "\n   In a clean checkout of {}, run: {run}",
                    short(&self.commit)
                );
            }
            if step.stands != Stands::Done && !step.waits_for.is_empty() {
                let numbers: Vec<String> = step.waits_for.iter().map(usize::to_string).collect();
                let _ = write!(text, "\n   It waits for step {}.", numbers.join(", "));
            }
        }
        let starts: Vec<&ShownStep> = self.steps.iter().filter(|step| step.can_start).collect();
        if self.steps.iter().all(|step| step.stands == Stands::Done) {
            text.push_str("\n\nEvery step is done.");
        } else if starts.is_empty() {
            text.push_str(
                "\n\nNo step can be started until those not checked or not known are settled.",
            );
        } else {
            text.push_str("\n\nCan be started now:");
            for step in starts {
                let _ = write!(text, "\n- {}. {}", step.number, step.title);
            }
        }
        text
    }
}

fn path_there(tip: &Tip, root: &Path, path: &str) -> anyhow::Result<Looked> {
    Ok(match tip.holds(root, path)? {
        true => Looked::plain(Stands::Done, format!("{path} exists")),
        false => Looked::plain(Stands::NotDone, format!("{path} does not exist")),
    })
}

fn closed(github: &mut OnGithub<'_>, number: u64) -> Looked {
    match github.standing(number) {
        Err(why) => not_known(number, &why),
        Ok(standing) if standing.is_closed() => {
            Looked::plain(Stands::Done, format!("#{number} is closed"))
        }
        Ok(_) => Looked::plain(Stands::NotDone, format!("#{number} is open")),
    }
}

fn merged(github: &mut OnGithub<'_>, number: u64) -> Looked {
    match github.standing(number) {
        Err(why) => not_known(number, &why),
        Ok(standing) => match standing.merged_at() {
            Some(at) => Looked::plain(Stands::Done, format!("#{number} was merged at {at}")),
            None if !standing.is_a_pull_request() => Looked::plain(
                Stands::NotDone,
                format!(
                    "#{number} is an issue, which is never merged: write closed = {number} in the plan"
                ),
            ),
            None if standing.is_closed() => Looked::plain(
                Stands::NotDone,
                format!("#{number} was closed without being merged"),
            ),
            None => Looked::plain(Stands::NotDone, format!("#{number} is open")),
        },
    }
}

fn not_known(number: u64, why: &str) -> Looked {
    Looked::plain(
        Stands::NotKnown,
        format!(
            "GitHub did not say how #{number} stands: {}",
            why.trim_end_matches('.')
        ),
    )
}

fn checked(found: AtTheTip, name: &str, tip: &Tip) -> anyhow::Result<Looked> {
    Ok(match found {
        AtTheTip::Passes(pass) => {
            Looked::plain(Stands::Done, format!("{name} passes on {}", pass.place()))
        }
        AtTheTip::Fails(failing) => Looked {
            since: Some((failing.broke_at, failing.since.commit.clone())),
            ..Looked::plain(Stands::NotDone, failing.in_words(name))
        },
        AtTheTip::NoSuchPackage { there } => Looked::plain(
            Stands::NotDone,
            format!(
                "{name} is on a package that does not exist on {}, {}",
                short(&tip.commit),
                match there.is_empty() {
                    true => String::from("which holds no package"),
                    false => format!("where it could be {}", there.join(", ")),
                }
            ),
        ),
        AtTheTip::NotChecked { before } => {
            let last = before
                .map(|last| {
                    format!(
                        "; its last verdict is a {} on {}",
                        last.verdict.name(),
                        last.place()
                    )
                })
                .unwrap_or_default();
            Looked {
                run: Some(command_for(name)?),
                ..Looked::plain(
                    Stands::NotChecked,
                    format!("{name} has no verdict on {}{last}", short(&tip.commit)),
                )
            }
        }
    })
}

fn command_for(name: &str) -> anyhow::Result<String> {
    let factory = wf::executable()?.to_string_lossy().into_owned();
    Ok(lane::shell_join(&[
        factory,
        RUN_CHECK.to_owned(),
        name.to_owned(),
        EVEN_IF_IT_PASSED.to_owned(),
    ]))
}
