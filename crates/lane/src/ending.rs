use tracker::Cause;

use crate::{Cx, MissingCheckProgram, Outcome};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndedBy {
    AllowanceUsedUp,
    AnotherApproachAsked,
    CalledOff,
    CheckAfterReviewFailed,
    ChildRefused,
    ClaimLost,
    ClaimedElsewhere,
    ConflictNotFound,
    GatherFailed,
    IssueClosed,
    KeyNamesNoIssue,
    LandingCheckFailed,
    LandingConflict,
    LeftTheStack,
    MergeRefused,
    MergeUndecided,
    NoCheckVerdict,
    NoProgram,
    NoReviewVerdict,
    ObserveFailed,
    OutsideLabels,
    OutsideScope,
    PayloadMisfit,
    PrepareFailed,
    PullRequestClosed,
    RepairChangedNothing,
    RepairGaveUp,
    RepairHandedBack,
    RepairLost,
    RepairWithoutAnswer,
    SessionsUsedUp,
    Suspended,
    ValueMisfit,
    ValueRefused,
    WaitRefused,
}

impl EndedBy {
    fn name(self) -> &'static str {
        match self {
            EndedBy::AllowanceUsedUp => "allowance used up",
            EndedBy::AnotherApproachAsked => "another approach asked for",
            EndedBy::CalledOff => "called off",
            EndedBy::CheckAfterReviewFailed => "check after the review failed",
            EndedBy::ChildRefused => "child refused",
            EndedBy::ClaimLost => "claim lost",
            EndedBy::ClaimedElsewhere => "claimed elsewhere",
            EndedBy::ConflictNotFound => "conflict not found",
            EndedBy::GatherFailed => "gathering failed",
            EndedBy::IssueClosed => "issue closed",
            EndedBy::KeyNamesNoIssue => "key names no issue",
            EndedBy::LandingCheckFailed => "landing check failed",
            EndedBy::LandingConflict => "landing conflict",
            EndedBy::LeftTheStack => "left the stack it was checked in",
            EndedBy::MergeRefused => "merge refused",
            EndedBy::MergeUndecided => "merge undecided",
            EndedBy::NoCheckVerdict => "no verdict from a check",
            EndedBy::NoProgram => "no program for the kind",
            EndedBy::NoReviewVerdict => "no verdict from a review",
            EndedBy::ObserveFailed => "observing failed",
            EndedBy::OutsideLabels => "outside the lane's labels",
            EndedBy::OutsideScope => "outside the scope",
            EndedBy::PayloadMisfit => "payload misfit",
            EndedBy::PrepareFailed => "preparing the work tree failed",
            EndedBy::PullRequestClosed => "pull request closed",
            EndedBy::RepairChangedNothing => "repair changed nothing",
            EndedBy::RepairGaveUp => "repair gave up",
            EndedBy::RepairHandedBack => "repair handed back",
            EndedBy::RepairLost => "repair lost",
            EndedBy::RepairWithoutAnswer => "repair without an answer",
            EndedBy::SessionsUsedUp => "sessions used up",
            EndedBy::Suspended => "suspended",
            EndedBy::ValueMisfit => "value misfit",
            EndedBy::ValueRefused => "value refused",
            EndedBy::WaitRefused => "wait refused",
        }
    }
}

impl From<EndedBy> for Cause {
    fn from(by: EndedBy) -> Cause {
        Cause::Named(by.name().to_owned())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Against {
    WinsOverTheProgram,
    YieldsToTheProgram,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Given {
    outcome: Outcome,
    cause: Cause,
    against: Against,
}

#[derive(Debug, Default)]
pub(crate) struct Endings {
    given: Vec<Given>,
    named_by_the_program: Option<String>,
}

impl Endings {
    fn give(&mut self, outcome: Outcome, cause: Cause, against: Against) -> Outcome {
        self.given.push(Given {
            outcome: outcome.clone(),
            cause,
            against,
        });
        outcome
    }

    pub(crate) fn aside(&mut self, cause: impl Into<Cause>, note: String) -> Outcome {
        self.give(
            Outcome::SetAside { note },
            cause.into(),
            Against::YieldsToTheProgram,
        )
    }

    pub(crate) fn name(&mut self, cause: String) {
        self.named_by_the_program = Some(cause);
    }

    pub(crate) fn add_to_why(&mut self, outcome: Outcome, more: &str) -> Outcome {
        let said = |why: String| format!("{why}\n\n{more}");
        let told = match outcome.clone() {
            Outcome::Cant { why } => Outcome::Cant { why: said(why) },
            Outcome::HandedBack { why } => Outcome::HandedBack { why: said(why) },
            other => other,
        };
        for given in &mut self.given {
            if given.outcome == outcome {
                given.outcome = told.clone();
            }
        }
        told
    }

    pub(crate) fn cause_of(
        self,
        outcome: &Outcome,
        gate_never_launched: Option<MissingCheckProgram>,
    ) -> Cause {
        let given = self
            .given
            .into_iter()
            .rev()
            .find(|given| given.outcome == *outcome);
        match outcome {
            Outcome::Needs { .. } => Cause::NeedsOperator,
            Outcome::Cant { .. } | Outcome::HandedBack { .. } => match given {
                Some(Given {
                    cause,
                    against: Against::WinsOverTheProgram,
                    ..
                }) => cause,
                given => gate_never_launched
                    .map(|missing| missing.cause())
                    .or(self.named_by_the_program.map(Cause::Named))
                    .or(given.map(|given| given.cause))
                    .unwrap_or(Cause::Unclassified),
            },
            Outcome::SetAside { .. } => given.map_or(Cause::Unclassified, |given| given.cause),
            Outcome::Landed(_) | Outcome::HandedOff(_) | Outcome::Finished { .. } => {
                Cause::Unclassified
            }
        }
    }
}

impl Cx<'_> {
    pub(crate) fn give_up(&mut self, cause: Cause, why: String) -> Outcome {
        self.endings
            .give(Outcome::Cant { why }, cause, Against::WinsOverTheProgram)
    }

    pub(crate) fn cant(&mut self, cause: impl Into<Cause>, why: String) -> Outcome {
        self.endings.give(
            Outcome::Cant { why },
            cause.into(),
            Against::YieldsToTheProgram,
        )
    }

    pub(crate) fn hand_back(&mut self, cause: impl Into<Cause>, why: String) -> Outcome {
        self.endings.give(
            Outcome::HandedBack { why },
            cause.into(),
            Against::YieldsToTheProgram,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Against, EndedBy, Endings};
    use crate::{MissingCheckProgram, Outcome};
    use tracker::Cause;

    fn cant(why: &str) -> Outcome {
        Outcome::Cant { why: why.into() }
    }

    fn cause_when(
        against: Against,
        named: Option<&str>,
        missing: Option<MissingCheckProgram>,
        ended: &Outcome,
    ) -> Cause {
        let mut endings = Endings {
            named_by_the_program: named.map(String::from),
            ..Endings::default()
        };
        endings.give(cant("wf's words"), Cause::FixRounds, against);
        endings.cause_of(ended, missing)
    }

    #[test]
    fn wfs_own_cause_goes_with_the_outcome_wf_gave_and_no_other() {
        let named = || Cause::Named(String::from("gate failed"));
        let missing = || MissingCheckProgram {
            check: String::from("tests"),
            program: String::from("carg0"),
        };
        let (wins, yields) = (Against::WinsOverTheProgram, Against::YieldsToTheProgram);
        let (wfs, programs) = (cant("wf's words"), cant("tried another way"));
        for (against, name, never_launched, ended, cause) in [
            (wins, Some("gate failed"), None, &wfs, Cause::FixRounds),
            (wins, None, Some(missing()), &wfs, Cause::FixRounds),
            (wins, Some("gate failed"), None, &programs, named()),
            (wins, None, None, &programs, Cause::Unclassified),
            (yields, None, None, &wfs, Cause::FixRounds),
            (yields, Some("gate failed"), None, &wfs, named()),
            (
                yields,
                Some("gate failed"),
                Some(missing()),
                &wfs,
                missing().cause(),
            ),
            (yields, None, None, &programs, Cause::Unclassified),
        ] {
            let found = cause_when(against, name, never_launched, ended);
            assert_eq!(found, cause, "{against:?}, {name:?}, {ended:?}");
        }
    }

    #[test]
    fn an_older_build_reads_a_new_cause_by_its_name() {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum CauseOfAnOlderBuild {
            Named(String),
        }
        for (cause, name) in [
            (
                Cause::from(EndedBy::RepairChangedNothing),
                "repair changed nothing",
            ),
            (Cause::from(EndedBy::IssueClosed), "issue closed"),
            (Cause::broken_base(), "branch broken"),
        ] {
            let stored = serde_json::to_string(&cause).unwrap();
            let CauseOfAnOlderBuild::Named(shown) = serde_json::from_str(&stored).unwrap();
            assert_eq!(shown, name);
        }
    }

    #[test]
    fn a_unit_wf_sets_aside_has_wfs_cause_and_one_a_program_sets_aside_has_none() {
        let set_aside = |endings: &mut Endings| {
            endings.aside(EndedBy::PullRequestClosed, String::from("it was closed"))
        };
        let mut endings = Endings::default();
        let outcome = set_aside(&mut endings);
        assert_eq!(
            endings.cause_of(&outcome, None).to_string(),
            "pull request closed"
        );
        assert_eq!(
            Endings::default().cause_of(&outcome, None),
            Cause::Unclassified
        );
    }
}
