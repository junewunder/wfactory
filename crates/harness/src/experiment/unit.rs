use std::path::{Path, PathBuf};

use experiments::{
    Answer, Id, PlannedTrial, Reading, Record, Records, SessionCount, State, TooEasy, Trials,
};
use serde::{Deserialize, Serialize};
use wf::anyhow::{Error, Result, ensure};
use wf::{
    Cx, HowItRan, IssueRef, Issues, Outcome, Ran, Run, SignedDuration, Stop, Unit, Workspace,
};

use super::admission;
use crate::arm;
use crate::intake::marked;
use crate::trial_run::{self, room};

pub const KIND: &str = "experiment";
pub const LANE: &str = "experiments";
const PLANNED: &str = "planned_trials";
const SO_FAR: &str = "trials_so_far";
const APPROVAL: &str = "approval";
const TRIAL_LIMIT: SignedDuration = SignedDuration::from_hours(12);

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    pub experiment: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<IssueRef>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Planned {
    record: Record,
    trials: Vec<PlannedTrial>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct SoFar {
    recorded: usize,
    next: Option<usize>,
    sessions: SessionCount,
    flipped_to_fail: usize,
    #[serde(default)]
    set_aside: usize,
    #[serde(default)]
    too_easy: Option<TooEasy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ends {
    AtTheLimit { flipped: usize, limit: u32 },
    TooEasy(TooEasy),
    AllRecorded { set_aside: usize },
    OutOfSessions { sessions: SessionCount },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    Run(usize),
    End(Ends),
}

impl Planned {
    fn read(root: &Path, id: Id) -> Result<Planned> {
        let record = Records::of_checkout(root).read(id)?;
        let title = record.title();
        ensure!(
            record.status() == State::Running,
            "{title} is {} on the default branch, and only a running experiment takes trials: land its record as experiment start {id} leaves it, then requeue the unit",
            record.status()
        );
        ensure!(
            record.session_budget.is_some(),
            "{title} has no session_budget, so nothing says when its trials have cost enough. {}",
            record.ways_to_change_design()
        );
        let trials = record.plan(id.seed())?;
        for case in &record.cases {
            cases::known_title(root, case)?;
        }
        for arm in record
            .arms
            .iter()
            .flat_map(|arms| [&arms.baseline, &arms.changed])
        {
            arm::named(Some(arm.clone())).map_err(|unknown| {
                Error::msg(format!("{title} cannot be worked as a unit: {unknown}"))
            })?;
        }
        Ok(Planned { record, trials })
    }

    fn so_far(&self, kept: &Trials) -> Result<SoFar> {
        let trials = kept.of_experiment(self.record.id())?;
        let is_recorded =
            |planned: &PlannedTrial| trials.iter().any(|trial| planned.is_recorded_by(trial));
        let comparison = self.record.compare(&trials)?;
        Ok(SoFar {
            recorded: self.trials.iter().filter(|it| is_recorded(it)).count(),
            next: self
                .trials
                .iter()
                .position(|it| !is_recorded(it) && !comparison.sets_aside(it.side, &it.case)),
            sessions: kept.session_count(&self.record)?,
            flipped_to_fail: comparison.count(Answer::FlippedToFail),
            set_aside: comparison.read_as(Reading::SetAside).count(),
            too_easy: comparison.too_easy(),
        })
    }

    fn limit(&self) -> Option<u32> {
        self.record.arms.as_ref()?.max_cases_flipped_to_fail
    }

    fn note(&self, so_far: &SoFar, ends: Ends) -> String {
        format!(
            "{} has {} of its {} planned trials recorded: {ends}",
            self.record.title(),
            so_far.recorded,
            self.trials.len()
        )
    }

    fn run(&self, factory: &Path, trial: &PlannedTrial) -> Run {
        let PlannedTrial {
            case, repeat, arm, ..
        } = trial;
        let (id, repeat) = (self.record.id().to_string(), repeat.to_string());
        let args = [
            "trial",
            "run",
            "--experiment",
            &id,
            "--case",
            case,
            "--arm",
            arm,
            "--repeat",
            &repeat,
        ];
        Run {
            name: format!("trial of {case} under {arm}, repeat {repeat}"),
            command: std::iter::once(factory.to_string_lossy().into_owned())
                .chain(args.map(String::from))
                .collect(),
            time_limit: TRIAL_LIMIT,
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        }
    }
}

impl Planned {
    fn its_state_dir(&self, state_dir: &Path, trial: &PlannedTrial) -> Result<PathBuf> {
        let PlannedTrial {
            case, repeat, arm, ..
        } = trial;
        trial_run::its_state_dir(state_dir, self.record.id(), case, arm, *repeat)
    }
}

impl SoFar {
    fn then(&self, limit: Option<u32>) -> Then {
        let flipped = self.flipped_to_fail;
        if let Some(limit) = limit.filter(|limit| flipped > 0 && flipped >= *limit as usize) {
            return Then::End(Ends::AtTheLimit { flipped, limit });
        }
        if let Some(too_easy) = self.too_easy {
            return Then::End(Ends::TooEasy(too_easy));
        }
        match self.next {
            None => Then::End(Ends::AllRecorded {
                set_aside: self.set_aside,
            }),
            Some(_) if self.sessions.sessions_left() == Some(0) => Then::End(Ends::OutOfSessions {
                sessions: self.sessions,
            }),
            Some(next) => Then::Run(next),
        }
    }

    fn told(&self, note: &str) -> String {
        let flipped = self.flipped_to_fail;
        format!(
            "{note}.\n\nIt used {}, and {flipped} {} flipped to fail.",
            self.sessions,
            cases(flipped)
        )
    }
}

impl std::fmt::Display for Ends {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ends::AtTheLimit { flipped, limit } => {
                write!(
                    f,
                    "it stopped because {flipped} {} flipped to fail and its limit is {limit}",
                    cases(*flipped)
                )
            }
            Ends::TooEasy(too_easy) => write!(f, "it stopped because its cases are {too_easy}"),
            Ends::AllRecorded { set_aside: 0 } => f.write_str("every trial in its plan has run"),
            Ends::AllRecorded { set_aside } => write!(
                f,
                "every trial in its plan has run but those under the changed arm on {set_aside} {} the baseline arm passed every time",
                cases(*set_aside)
            ),
            Ends::OutOfSessions { sessions } => write!(
                f,
                "it stopped because its session budget has none left, with {sessions} used"
            ),
        }
    }
}

pub fn worked_by(unit: &Unit) -> Result<Option<Id>> {
    if unit.kind != KIND {
        return Ok(None);
    }
    let Asked { experiment, .. } = unit.payload()?;
    Ok(Some(experiment))
}

fn cases(count: usize) -> &'static str {
    if count == 1 { "case" } else { "cases" }
}

pub fn work(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let Asked { experiment, issue } = unit.payload()?;
    let span = tracing::info_span!(
        "experiment_unit",
        unit = cx.unit().0,
        attempt = cx.attempt(),
        experiment = %experiment
    );
    let _entered = span.enter();
    let factory = match wf::executable() {
        Ok(factory) => factory,
        Err(why) => {
            return Ok(Outcome::HandedBack {
                why: why.to_string(),
            });
        }
    };
    let workspace = cx.workspace_at_tip()?;
    if let Some(at) = &issue
        && let Some(ended) = unless_still_approved(cx, &workspace, at, experiment)?
    {
        return Ok(ended);
    }
    let planned = cx.observe(&workspace, PLANNED, |tree| {
        Planned::read(&tree.path, experiment).map_err(in_full)
    })?;
    let kept = Trials::of_state_dir(cx.state_dir());
    let mut just_ran = None;
    loop {
        let so_far = cx.observe(&workspace, SO_FAR, |_| {
            planned.so_far(&kept).map_err(in_full)
        })?;
        let next = match so_far.then(planned.limit()) {
            Then::End(ends) => {
                let note = planned.note(&so_far, ends);
                if let Some(at) = &issue
                    && let Some(untold) = tell(cx, &workspace, at, &so_far.told(&note))?
                {
                    return Ok(untold);
                }
                return Ok(Outcome::finished(note));
            }
            Then::Run(next) => next,
        };
        let run = planned.run(&factory, &planned.trials[next]);
        if just_ran == Some(next) {
            return Ok(Outcome::HandedBack {
                why: format!(
                    "the {} ended well and left no record in {}",
                    run.name,
                    cx.state_dir().display()
                ),
            });
        }
        let its_state_dir = planned.its_state_dir(cx.state_dir(), &planned.trials[next]);
        let ran = cx.run_leaving_out(&workspace, run, &|launched, now| {
            let waited = its_state_dir
                .as_deref()
                .map(|at| room::read(at, launched, now));
            match waited {
                Ok(Ok(waited)) => waited,
                Ok(Err(_)) | Err(_) => SignedDuration::ZERO,
            }
        })?;
        if !ran.succeeded() {
            return Ok(Outcome::HandedBack {
                why: unrecorded(&ran),
            });
        }
        just_ran = Some(next);
    }
}

fn unless_still_approved(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    at: &IssueRef,
    experiment: Id,
) -> Result<Option<Outcome>, Stop> {
    let gh = cx.gh().clone();
    let read: Result<Option<String>, String> = cx.observe(workspace, APPROVAL, |tree| {
        Ok::<_, String>(admission::withdrawn(&gh, &tree.path, at, experiment))
    })?;
    Ok(match read {
        Ok(withdrawn) => withdrawn.map(|note| Outcome::SetAside { note }),
        Err(why) => Some(Outcome::HandedBack { why }),
    })
}

fn tell(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    at: &IssueRef,
    said: &str,
) -> Result<Option<Outcome>, Stop> {
    let body = marked(said, cx.unit());
    if let Err(error) = lane::issue_comments::Filing::Automatic.authorize(
        cx.gh(),
        &workspace.path,
        &at.repo,
        cx.state_dir(),
        &wf::json!({"issue":at, "body":body}),
    ) {
        return Ok(Some(Outcome::HandedBack {
            why: error.to_string(),
        }));
    }
    let comment = Issues::new(cx.gh(), &workspace.path, &at.repo).comment_step(at.number, &body);
    let ran = cx.run(workspace, comment)?;
    Ok((!ran.succeeded()).then(|| Outcome::HandedBack {
        why: format!(
            "the experiment ended and the comment that says so could not be posted on {} ({}). The next attempt runs no trial again and posts it. gh said:\n{}",
            at.key(),
            ran.how,
            said_by(&ran)
        ),
    }))
}

fn said_by(ran: &Ran) -> String {
    ran.output_tail()
        .unwrap_or_else(|error| format!("its output cannot be read: {error}"))
}

fn in_full(error: Error) -> String {
    format!("{error:#}")
}

fn unrecorded(ran: &Ran) -> String {
    let goes_on = match ran.how {
        HowItRan::TimedOut { .. } => ", and the next attempt goes on from what it left",
        HowItRan::Exited { .. } | HowItRan::Lost { .. } => "",
    };
    let said = said_by(ran);
    format!(
        "the {} recorded nothing ({}){goes_on}. Its output is {}:\n{said}",
        ran.name,
        ran.how,
        ran.output.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn so_far(next: Option<usize>, used: usize, flipped_to_fail: usize) -> SoFar {
        SoFar {
            recorded: 0,
            next,
            sessions: SessionCount {
                used,
                budget: Some(3),
            },
            flipped_to_fail,
            set_aside: 0,
            too_easy: None,
        }
    }

    #[test]
    fn it_goes_on_until_the_limit_the_plan_or_the_budget_ends_it() {
        let at_the_limit = |flipped, limit| Then::End(Ends::AtTheLimit { flipped, limit });
        for (seen, limit, then) in [
            (so_far(Some(0), 0, 0), Some(1), Then::Run(0)),
            (so_far(Some(2), 2, 0), None, Then::Run(2)),
            (so_far(Some(2), 2, 1), None, Then::Run(2)),
            (so_far(Some(2), 2, 1), Some(2), Then::Run(2)),
            (so_far(Some(2), 2, 1), Some(1), at_the_limit(1, 1)),
            (so_far(None, 3, 2), Some(1), at_the_limit(2, 1)),
            (
                so_far(None, 3, 0),
                Some(1),
                Then::End(Ends::AllRecorded { set_aside: 0 }),
            ),
        ] {
            assert_eq!(seen.then(limit), then, "{seen:?} {limit:?}");
        }
        for used in [3, 4] {
            let seen = so_far(Some(3), used, 0);
            assert_eq!(
                seen.then(None),
                Then::End(Ends::OutOfSessions {
                    sessions: seen.sessions
                })
            );
        }
    }

    #[test]
    fn a_limit_of_no_flipped_case_stops_at_the_first_and_not_before_any() {
        assert_eq!(so_far(Some(0), 0, 0).then(Some(0)), Then::Run(0));
        assert_eq!(
            so_far(Some(2), 2, 1).then(Some(0)),
            Then::End(Ends::AtTheLimit {
                flipped: 1,
                limit: 0
            })
        );
    }
}
