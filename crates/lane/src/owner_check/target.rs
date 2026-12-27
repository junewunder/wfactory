use std::cell::Cell;
use std::path::Path;

use jobs::JobId;

use crate::Error;
use crate::check::RunCheck;
use crate::finished_check::FinishedCheck;
use crate::listed_targets::{ListedTargets, NoTarget, with_more};
use crate::needed_checks::OperatorCheck;

pub(crate) const ONLY_THE_TARGET: &str = "Only the target was run: the rest of the check has not been run, and this never counts for the whole check.";

#[derive(Debug, Clone)]
pub struct CheckTarget {
    pub description: String,
    pub args: fn(&Path, &str) -> Result<Vec<String>, String>,
}

impl PartialEq for CheckTarget {
    fn eq(&self, other: &CheckTarget) -> bool {
        self.description == other.description && std::ptr::fn_addr_eq(self.args, other.args)
    }
}

impl Eq for CheckTarget {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Part {
    pub(super) target: String,
    pub(super) whole: RunCheck,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ToRun {
    pub(super) check: RunCheck,
    pub(super) part: Option<Part>,
}

impl ToRun {
    pub(super) fn of(
        check: &OperatorCheck,
        target: Option<&str>,
        checkout: &Path,
    ) -> Result<ToRun, Error> {
        let whole = check.run.clone();
        if let Some(listed) = check.listed_targets() {
            return ToRun::on_a_listed(listed, whole, target, checkout);
        }
        let Some(target) = target else {
            return Ok(ToRun {
                check: whole,
                part: None,
            });
        };
        let name = || whole.name.clone();
        let takes = check
            .target()
            .ok_or_else(|| Error::CheckTakesNoTarget { name: name() })?;
        let more = (takes.args)(checkout, target)
            .map_err(|why| Error::CheckTargetRefused { name: name(), why })?;
        if more.is_empty() {
            return Err(Error::CheckTargetIsTheWhole {
                name: name(),
                target: target.to_owned(),
            });
        }
        Ok(ToRun::on_a_part(whole, target, &more))
    }

    fn on_a_listed(
        listed: &ListedTargets,
        whole: RunCheck,
        target: Option<&str>,
        checkout: &Path,
    ) -> Result<ToRun, Error> {
        let name = whole.name.clone();
        let Some(target) = target else {
            return Err(Error::CheckNeedsATarget {
                name,
                takes: listed.in_words(checkout),
            });
        };
        Ok(ToRun::on_a_part(whole, target, &[target.to_owned()]))
    }

    fn on_a_part(whole: RunCheck, target: &str, more: &[String]) -> ToRun {
        ToRun {
            check: RunCheck {
                command: with_more(&whole.command, more),
                must_run_tests: whole.must_run_tests.run_on_a_target(),
                ..whole.clone()
            },
            part: Some(Part {
                target: target.to_owned(),
                whole,
            }),
        }
    }

    pub(super) fn target(&self) -> Option<String> {
        self.part.as_ref().map(|part| part.target.clone())
    }
}

#[derive(Debug, Default)]
pub(super) struct NotYetListed<'a>(Cell<Option<&'a ListedTargets>>);

impl<'a> NotYetListed<'a> {
    pub(super) fn of(check: &'a OperatorCheck) -> NotYetListed<'a> {
        NotYetListed(Cell::new(check.listed_targets()))
    }

    pub(super) fn lists_it_before_a_start(
        &self,
        to_run: &ToRun,
        checkout: &Path,
        run_that_stands: Option<JobId>,
    ) -> Result<bool, Error> {
        let Some((listed, part)) = self.0.take().zip(to_run.part.as_ref()) else {
            return Ok(false);
        };
        let name = to_run.check.name.clone();
        let with_the_run_that_stands = |why: String| match run_that_stands {
            Some(job) => format!(
                "{why}. Its earlier run on that target, job {job}, was left as it is: call run_check with restart false to hear it"
            ),
            None => why,
        };
        match listed.pick(checkout, &part.target) {
            Ok(_) => Ok(true),
            Err(NoTarget::Refused(why)) => Err(Error::CheckTargetRefused {
                name,
                why: with_the_run_that_stands(why),
            }),
            Err(NoTarget::Unread(why)) => Err(Error::CheckTargetsUnread {
                name,
                why: with_the_run_that_stands(why),
            }),
        }
    }
}

pub(crate) fn note(finished: &FinishedCheck) -> Option<String> {
    finished
        .target
        .as_ref()
        .map(|_| String::from(ONLY_THE_TARGET))
}
