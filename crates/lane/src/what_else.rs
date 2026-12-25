use std::path::Path;

use jiff::SignedDuration;
use jobs::JobId;
use serde::{Deserialize, Serialize};

use crate::findings::{KINDS_FOR_COMMANDS, KINDS_FOR_TOOLS};
use crate::further_findings::FIRST_ROUND;
use crate::journal::InFlight;
use crate::review::{
    NOT_AT_THE_CANDIDATE, REVIEW_STEP, ReviewAsk, ReviewRecord, ReviewStep, Reviewed,
};
use crate::session::{DEFAULT_SILENT_AFTER, PickedBy, Worker, WorkerAsk, shell_join};
use crate::tools::{SUBMIT_TOOL, served_name};
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum WhatElse {
    More { findings: String },
    NothingMore,
    NoAnswer { why: String },
}

impl WhatElse {
    pub fn name(&self) -> &'static str {
        match self {
            WhatElse::More { .. } => "more",
            WhatElse::NothingMore => "nothing_more",
            WhatElse::NoAnswer { .. } => "no_answer",
        }
    }

    pub fn why_no_answer(&self) -> Option<&str> {
        match self {
            WhatElse::NoAnswer { why } => Some(why),
            WhatElse::More { .. } | WhatElse::NothingMore => None,
        }
    }

    fn of(answered: Reviewed) -> WhatElse {
        match answered {
            Reviewed::Fix { findings } => WhatElse::More { findings },
            Reviewed::Pass { .. } => WhatElse::NothingMore,
            Reviewed::AnotherApproach { why } | Reviewed::NoVerdict { why } => {
                WhatElse::NoAnswer { why }
            }
        }
    }

    fn added_to(&self, first: &str) -> Reviewed {
        Reviewed::Fix {
            findings: match self {
                WhatElse::More { findings } => format!("{}\n\n{findings}", first.trim_end()),
                WhatElse::NothingMore | WhatElse::NoAnswer { .. } => first.to_owned(),
            },
        }
    }
}

const WHAT_ELSE: &str = "You asked for a fix, and your findings stand. They go to the next session together with what you answer now, as one list.

Go over the same change once more, also the parts you have not read closely yet. What else in it would you refuse? A problem named now is fixed in the same round, and one named later costs another. Name only specific problems you would refuse the change for, and do not repeat a finding you gave. Nothing more is a fine answer.

---
You are reviewing this work, not changing it: you cannot edit files, and a change you make anyway is undone and this answer counts for nothing.";

pub fn what_else_prompt(tools: bool, submit_command: &[String]) -> String {
    let ends = if tools {
        format!(
            "End by calling the `submit` tool ({}) once, then stop. Here its `outcome` is one of:
- `fix` if there is more; `findings` gives each one by itself: where, what is wrong, and why. {KINDS_FOR_TOOLS}
- `pass` if there is nothing more; `report` says so. It does not pass the change.",
            served_name(SUBMIT_TOOL)
        )
    } else {
        let submit = shell_join(submit_command);
        format!(
            "End by running exactly one of these commands, then stop:
- `{submit} --outcome fix --finding \"<kind>: <where, what is wrong, and why>\"` if there is more, with a --finding of its own for each. {KINDS_FOR_COMMANDS}
- `{submit} --outcome pass --report \"nothing more\"` if there is nothing more. It does not pass the change."
        )
    };
    format!("{WHAT_ELSE} {ends}")
}

impl Cx<'_> {
    pub(crate) fn ask_what_else(
        &mut self,
        workspace: &Workspace,
        reviewed: &ReviewStep,
        worker: &dyn Worker,
        first: &ReviewRecord,
        findings: &str,
    ) -> Result<Reviewed, Stop> {
        let session = first.conversation();
        let step = ReviewStep {
            ask: ReviewAsk {
                another_approach: None,
                ..reviewed.ask.clone()
            },
            continues: Some(session.clone()),
            ..reviewed.clone()
        };
        let selected = self.selected(step, worker)?;
        let record: ReviewRecord = self.step(REVIEW_STEP, &selected, |cx, in_flight| {
            let submit_command = cx.settings.submit_command.clone();
            let time_limit = cx.time_left(first, reviewed.ask.time_limit)?;
            let ask = WorkerAsk {
                worker,
                picked_by: PickedBy::who_held(&session, &reviewed.choice()),
                prompt: &|tools| what_else_prompt(tools, &submit_command),
                time_limit,
                memory_max: None,
                memory_needed: None,
                slots: &[],
                may_run: &[],
                may_start: &[],
                silent_after: DEFAULT_SILENT_AFTER,
                choice: reviewed.choice(),
                continues: Some(&session),
                attempt_goes_on_unserved: true,
            };
            cx.run_what_else(
                &workspace.path,
                &selected.input,
                &ask,
                (findings, first.round.unwrap_or(FIRST_ROUND)),
                in_flight,
            )
        })?;
        self.unless_not_counted()?;
        Ok(record.reviewed)
    }

    fn run_what_else(
        &mut self,
        dir: &Path,
        step: &ReviewStep,
        ask: &WorkerAsk<'_>,
        (findings, round): (&str, u32),
        in_flight: InFlight,
    ) -> Result<ReviewRecord, Stop> {
        if self.found_by_tag(in_flight.seq)?.is_none()
            && let Some(why) = self.why_not_asked(dir, &step.commit, ask)?
        {
            let what_else = WhatElse::NoAnswer { why };
            let record = ReviewRecord {
                what_else: Some(what_else.clone()),
                ..ReviewRecord::without_a_reviewer(what_else.added_to(findings))
            };
            self.log_review(&record, in_flight.effect, None);
            return Ok(record);
        }
        let worked = self.run_worker(dir, ask, in_flight)?;
        let answered =
            self.submitted_by_reviewer(dir, step, &worked, ask.time_limit, in_flight.seq)?;
        let sorted = self.sorted_review(answered, &worked, Some(round), in_flight)?;
        let what_else = WhatElse::of(sorted.reviewed);
        let record = ReviewRecord {
            reviewed: what_else.added_to(findings),
            what_else: Some(what_else),
            ..sorted
        };
        self.log_review(&record, in_flight.effect, Some(&worked));
        Ok(record)
    }

    fn why_not_asked(
        &self,
        dir: &Path,
        commit: &str,
        ask: &WorkerAsk<'_>,
    ) -> Result<Option<String>, Error> {
        if !ask.time_limit.is_positive() {
            return Ok(Some(String::from(
                "the first answer used up the review's time limit",
            )));
        }
        if !self.is_at(dir, commit)? {
            return Ok(Some(String::from(NOT_AT_THE_CANDIDATE)));
        }
        if let Some(earlier) = ask.continues
            && let Err(why) = Self::continuable(dir, ask, earlier)
        {
            return Ok(Some(format!(
                "the reviewer's session cannot be continued: {why}"
            )));
        }
        let plan = self.with_level(ask.worker.plan())?;
        let pause = plan.and_then(|plan| plan.pause(self.settings, self.clock.now()));
        Ok(pause.map(|pause| format!("the reviewer's provider is paused: {}", pause.why)))
    }

    fn time_left(
        &self,
        first: &ReviewRecord,
        time_limit: SignedDuration,
    ) -> Result<SignedDuration, Error> {
        let Some(job) = first.job else {
            return Ok(time_limit);
        };
        let job = jobs::load_job(self.store.sql()?, JobId(job))?;
        let ran = job.ended_at.map_or(SignedDuration::ZERO, |ended_at| {
            ended_at.duration_since(job.launched_at)
        });
        Ok(time_limit.saturating_sub(ran))
    }
}
