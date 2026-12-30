use machines::unit::State;
use tracker::{Claim, EndValue, Tracker, Unit, UnitId};

use crate::commit_title::left_work_title;
use crate::ending::{EndedBy, Endings};
use crate::fence::{Hold, Site};
use crate::git::Git;
use crate::session::left_work_message;
use crate::start::StopAndWait;
use crate::workspace::{hold_trees, is_whole_work_tree, remove_work_tree};
use crate::{Cx, Error, Outcome, Program, Setup, Stop, unit_branch, work_tree};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settle {
    Finish {
        note: String,
        value: Option<EndValue>,
    },
    HandedOff {
        note: String,
    },
    Release {
        reason: String,
    },
    Escalate {
        reason: String,
    },
    SetAside {
        note: String,
    },
    Drop {
        note: String,
    },
    Suspended {
        on: String,
    },
    Nothing,
}

pub const LEFT_WORK_NOT_COMMITTED: &str = "the work the program left could not be committed, so its tree is kept for tidy. If only the lock of a killed git stands in the way, delete that lock by hand";
pub const DIVERGED: &str = "the program diverged from its journal";

pub fn settle_of(ended: &Result<Outcome, Stop>) -> Settle {
    match ended {
        Ok(Outcome::Landed(landed)) => Settle::Finish {
            note: format!("landed {}", landed.commit()),
            value: None,
        },
        Ok(Outcome::HandedOff(handed)) => Settle::HandedOff {
            note: format!(
                "handed off candidate {} at {}",
                handed.candidate(),
                handed.commit()
            ),
        },
        Ok(Outcome::HandedBack { why }) => Settle::Release {
            reason: why.clone(),
        },
        Ok(Outcome::Cant { why }) => Settle::Escalate {
            reason: format!("can't: {why}"),
        },
        Ok(Outcome::Needs { question }) => Settle::Escalate {
            reason: format!("needs: {question}"),
        },
        Ok(Outcome::Finished { note, value }) => Settle::Finish {
            note: format!("finished: {note}"),
            value: value.clone(),
        },
        Ok(Outcome::SetAside { note }) => Settle::SetAside {
            note: format!("set aside: {note}"),
        },
        Err(Stop::ClaimLost | Stop::Recalled) => Settle::Nothing,
        Err(Stop::FenceLost { why, .. }) => Settle::Drop {
            note: format!("dropped: {why}"),
        },
        Err(Stop::FenceLetGo { why }) => Settle::SetAside {
            note: format!("set aside: {why}"),
        },
        Err(Stop::Suspended { on }) => Settle::Suspended { on: on.clone() },
        Err(stop @ Stop::Diverged { .. }) => Settle::Escalate {
            reason: format!("{DIVERGED}: {stop}"),
        },
        Err(
            stop @ (Stop::NoProgram { .. }
            | Stop::GatherFailed { .. }
            | Stop::ObserveFailed { .. }
            | Stop::PrepareFailed { .. }
            | Stop::WaitRefused { .. }
            | Stop::ChildRefused { .. }
            | Stop::SessionsUsedUp(_)
            | Stop::MissingCheckProgram(_)
            | Stop::AllowanceUsedUp(_)
            | Stop::PayloadMisfit(_)
            | Stop::ValueRefused(_)
            | Stop::ValueMisfit(_)
            | Stop::Previewed { .. }),
        ) => Settle::Escalate {
            reason: stop.to_string(),
        },
        Err(
            stop @ Stop::Broken(
                Error::StartMissing { .. }
                | Error::TreesMixed { .. }
                | Error::MeasuresAwayFromItsBranch { .. }
                | Error::UnknownScope { .. }
                | Error::LandsThroughItsScope { .. }
                | Error::LandsOnlyByPullRequest { .. }
                | Error::ForkOfItsOwnAccount { .. }
                | Error::BringsBack { .. },
            ),
        ) => Settle::Escalate {
            reason: stop.to_string(),
        },
        Err(
            stop @ (Stop::Broken(_)
            | Stop::CalledOff { .. }
            | Stop::OutsideScope { .. }
            | Stop::FromAnotherBuild { .. }),
        ) => Settle::Release {
            reason: stop.to_string(),
        },
    }
}

#[derive(Debug)]
pub struct Settled {
    pub unit: UnitId,
    pub attempt: u32,
    pub ended: Result<Outcome, Stop>,
    pub settle: Settle,
    pub wrote: Result<Option<Unit>, Error>,
}

impl Settled {
    pub fn claim_lost(&self) -> bool {
        matches!(self.ended, Err(Stop::ClaimLost))
            || matches!(
                self.wrote,
                Err(Error::Tracker(tracker::Error::Stale { .. }))
            )
    }

    pub fn outcome_name(&self) -> &'static str {
        match &self.ended {
            Ok(Outcome::Landed(_)) => "landed",
            Ok(Outcome::HandedOff(_)) => "handed_off",
            Ok(Outcome::HandedBack { .. }) => "handed_back",
            Ok(Outcome::Cant { .. }) => "cant",
            Ok(Outcome::Needs { .. }) => "needs",
            Ok(Outcome::Finished { .. }) => "finished",
            Ok(Outcome::SetAside { .. }) => "set_aside",
            Err(Stop::ClaimLost) => "claim_lost",
            Err(Stop::Recalled) => "recalled",
            Err(Stop::Diverged { .. }) => "diverged",
            Err(Stop::FromAnotherBuild { .. }) => "from_another_build",
            Err(Stop::NoProgram { .. }) => "no_program",
            Err(Stop::GatherFailed { .. }) => "gather_failed",
            Err(Stop::ObserveFailed { .. }) => "observe_failed",
            Err(Stop::PrepareFailed { .. }) => "prepare_failed",
            Err(Stop::PayloadMisfit(_)) => "payload_misfit",
            Err(Stop::ValueRefused(_)) => "value_refused",
            Err(Stop::ValueMisfit(_)) => "value_misfit",
            Err(Stop::Broken(_)) => "broken",
            Err(Stop::CalledOff { .. }) => "called_off",
            Err(Stop::SessionsUsedUp(_)) => "sessions_used_up",
            Err(Stop::MissingCheckProgram(_)) => "missing_check_program",
            Err(Stop::AllowanceUsedUp(used_up)) => used_up.outcome_name(),
            Err(Stop::Suspended { .. }) => "suspended",
            Err(Stop::WaitRefused { .. }) => "wait_refused",
            Err(Stop::ChildRefused { .. }) => "child_refused",
            Err(Stop::FenceLost { .. }) => "fence_lost",
            Err(Stop::FenceLetGo { .. }) => "fence_let_go",
            Err(Stop::OutsideScope { .. }) => "outside_scope",
            Err(Stop::Previewed { .. }) => "previewed",
        }
    }
}

pub fn run(setup: &mut Setup<'_>, program: Program, claim: &Claim) -> Settled {
    let unit = &claim.unit;
    let span = tracing::info_span!(
        "run",
        unit = unit.id.0,
        attempt = claim.attempt,
        kind = unit.kind,
        holder = setup.settings.holder
    );
    let _entered = span.enter();
    let started = setup.clock.now();
    let (mut endings, mut gate_never_launched) = (Endings::default(), None);
    let ended = match hold_fence(setup, claim) {
        Ok(Hold::Held) => {
            let mut cx = Cx::new(setup, claim);
            let ended = cx
                .prepare_trees_given_back()
                .and_then(|()| program(&mut cx, unit));
            endings = std::mem::take(&mut cx.endings);
            gate_never_launched = cx.gate_never_launched.take();
            let ended = match cx.used_up {
                Some(used_up) => Err(used_up.stop()),
                None => ended,
            };
            let ended = match (cx.handed_back.take(), cx.suspended.take(), ended) {
                (Some(back), _, _) => Err(back.stop()),
                (None, Some(on), _) => Err(Stop::Suspended { on }),
                (None, None, Err(Stop::Suspended { on })) => {
                    Err(Stop::Broken(Error::SuspendedWithoutWaiting { on }))
                }
                (None, None, ended) => ended,
            };
            if matches!(ended, Err(Stop::FenceLost { .. })) {
                forget_remarks_of_a_lost_fence(setup, unit.id);
            }
            ended
        }
        Ok(Hold::Lost { by, why }) => Err(Stop::FenceLost {
            why,
            cause: by.into(),
        }),
        Ok(Hold::LetGo { why }) => Ok(endings.aside(EndedBy::PullRequestClosed, why)),
        Err(error) => Err(Stop::Broken(error)),
    };
    match &ended {
        Err(Stop::Broken(error)) => crate::outage::began_if_unanswered(setup, error, started),
        Ok(_) => crate::outage::passed(setup, started),
        Err(_) => {}
    }
    let stopped = match &ended {
        Err(Stop::Suspended { .. }) => Ok(()),
        Err(_) => StopAndWait {
            store: setup.store,
            os: setup.os,
            clock: setup.clock,
            poll: setup.settings.poll,
            stop_timeout: setup.settings.stop_timeout,
            build: &setup.settings.build,
        }
        .every_job_of(unit.id, claim.attempt),
        Ok(_) => {
            let started = StopAndWait {
                store: setup.store,
                os: setup.os,
                clock: setup.clock,
                poll: setup.settings.poll,
                stop_timeout: setup.settings.stop_timeout,
                build: &setup.settings.build,
            }
            .started_jobs_of(unit.id, claim.attempt);
            if let Err(error) = started {
                tracing::warn!(
                    name: "run.started_jobs_not_stopped",
                    unit = unit.id.0,
                    attempt = claim.attempt,
                    why = %error,
                    "run.started_jobs_not_stopped"
                );
            }
            Ok(())
        }
    };
    if let Err(error) = &stopped {
        tracing::warn!(
            name: "run.work_tree_kept",
            unit = unit.id.0,
            attempt = claim.attempt,
            path = %work_tree(&setup.state_dir, unit.id, claim.attempt).display(),
            why = %error,
            "run.work_tree_kept"
        );
    }
    let kept = match &stopped {
        Ok(()) => keep_left_work(setup, claim, &ended),
        Err(_) => Ok(false),
    };
    let cause = match (&ended, &kept) {
        (Err(stop @ Stop::FromAnotherBuild { .. }), _) => stop.cause(),
        (Err(Stop::Broken(error)), _) if error.says_nothing_about_the_work() => error.cause(),
        (_, Err(error)) => error.cause(),
        (Err(stop), _) => stop.cause(),
        (Ok(outcome), _) => endings.cause_of(outcome, gate_never_launched),
    };
    let settle = match &kept {
        Ok(_) => settle_of(&ended),
        Err(error) => Settle::Release {
            reason: format!("{LEFT_WORK_NOT_COMMITTED}: {error}"),
        },
    };
    let settle = match (&ended, settle) {
        (
            Err(Stop::FromAnotherBuild {
                build, began_by, ..
            }),
            Settle::Release { reason },
        ) => hand_back_for_another_build(setup, claim, build, began_by, reason),
        (Err(Stop::Broken(error)), Settle::Release { reason })
            if error.says_nothing_about_the_work() =>
        {
            hand_back_not_counted(setup, claim, reason, cause.clone())
        }
        (_, Settle::Escalate { reason }) => {
            let not_counted = setup
                .store
                .sql()
                .map_err(tracker::Error::from)
                .and_then(|conn| tracker::not_counted(conn, unit.id, claim.attempt));
            match not_counted {
                Ok(Some(why)) => Settle::Release {
                    reason: format!("{}; it would have said {reason}", Stop::CalledOff { why }),
                },
                _ => Settle::Escalate { reason },
            }
        }
        (_, settle) => settle,
    };
    if let Settle::SetAside { note } = &settle {
        close_fence_pull_request(setup, unit.id, claim.attempt, note);
    }
    let now = setup.clock.now();
    let mut tracker = Tracker::new(setup.store).with_max_attempts(setup.settings.max_attempts);
    let wrote = match &settle {
        Settle::Finish { note, value } => tracker
            .finish_with(unit.id, claim.attempt, note, value.clone(), now)
            .map(Some),
        Settle::Release { reason } => tracker
            .release_with_cause(unit.id, claim.attempt, reason, cause, now)
            .map(Some),
        Settle::Escalate { reason } => tracker
            .escalate_with_cause(unit.id, claim.attempt, reason, cause, now)
            .map(Some),
        Settle::SetAside { note } => tracker
            .set_aside_with_cause(unit.id, claim.attempt, note, cause, now)
            .map(Some),
        Settle::Drop { note } => tracker
            .lose_with_cause(unit.id, claim.attempt, note, cause, now)
            .map(Some),
        Settle::HandedOff { .. } | Settle::Suspended { .. } | Settle::Nothing => Ok(None),
    }
    .map_err(Error::from);
    if let (Ok(Some(ended)), Settle::Release { reason } | Settle::Escalate { reason }) =
        (&wrote, &settle)
        && matches!(ended.state, State::Done | State::Dropped)
    {
        close_fence_pull_request(setup, unit.id, claim.attempt, reason);
    }
    let settled = Settled {
        unit: unit.id,
        attempt: claim.attempt,
        ended,
        settle,
        wrote,
    };
    if let Err(error) = &settled.wrote
        && !settled.claim_lost()
    {
        tracing::warn!(
            name: "run.work_tree_kept",
            unit = unit.id.0,
            attempt = claim.attempt,
            path = %work_tree(&setup.state_dir, unit.id, claim.attempt).display(),
            why = %format!("the settle was not written, so the unit may still be claimed: {error}"),
            "run.work_tree_kept"
        );
    }
    if !settled.claim_lost()
        && stopped.is_ok()
        && matches!(kept, Ok(true))
        && settled.wrote.is_ok()
        && !matches!(settled.settle, Settle::Suspended { .. })
    {
        let git = Git::limited_to(setup.settings.git_limit);
        let path = work_tree(&setup.state_dir, unit.id, claim.attempt);
        let removed = hold_trees(&setup.state_dir)
            .and_then(|trees| remove_work_tree(&trees, &git, &setup.repo.root, &path));
        if let Err(error) = &removed {
            tracing::warn!(
                name: "run.work_tree_kept",
                unit = unit.id.0,
                attempt = claim.attempt,
                path = %path.display(),
                why = %error,
                "run.work_tree_kept"
            );
        }
        if let Settle::Finish { note, .. } = &settled.settle
            && settled.wrote.is_ok()
        {
            close_fence_pull_request(setup, unit.id, claim.attempt, note);
        }
        let landed = matches!(settled.ended, Ok(Outcome::Landed(_))) && settled.wrote.is_ok();
        if landed && removed.is_ok() {
            let deleted = unit_branch(setup.store, unit.id)
                .and_then(|branch| delete_branch_unless_gone(&git, &setup.repo.root, &branch));
            if let Err(error) = deleted {
                tracing::warn!(
                    name: "run.branch_kept",
                    unit = unit.id.0,
                    attempt = claim.attempt,
                    why = %error,
                    "run.branch_kept"
                );
            }
        }
    }
    crate::claim_part::tell_how_it_ended(setup, &settled);
    let error = match (&settled.ended, &settled.wrote) {
        (Err(stop), _) => Some(stop.to_string()),
        (_, Err(error)) => Some(error.to_string()),
        _ => None,
    };
    tracing::info!(
        name: "run.ended",
        unit = unit.id.0,
        attempt = claim.attempt,
        outcome = settled.outcome_name(),
        error,
        ms = setup.clock.now().duration_since(started).as_millis(),
        "run.ended"
    );
    settled
}

const REF_DOES_NOT_EXIST: i32 = 2;

fn delete_branch_unless_gone(
    git: &Git<'_>,
    root: &std::path::Path,
    branch: &str,
) -> Result<(), Error> {
    let Err(refused) = git.run(root, &["branch", "-q", "-D", branch]) else {
        return Ok(());
    };
    let name = format!("refs/heads/{branch}");
    let looked_up = git.ran(root, &["show-ref", "--exists", &name])?;
    if looked_up.code == Some(REF_DOES_NOT_EXIST) {
        Ok(())
    } else {
        Err(refused.into())
    }
}

fn hand_back_for_another_build(
    setup: &mut Setup<'_>,
    claim: &Claim,
    build: &os::Build,
    began_by: &str,
    reason: String,
) -> Settle {
    let (unit, attempt) = (claim.unit.id, claim.attempt);
    let before = attempt.saturating_sub(1);
    let handed_back_before = setup
        .store
        .sql()
        .map_err(tracker::Error::from)
        .and_then(|conn| tracker::handed_back_by(conn, unit, before));
    if let Ok(Some(earlier)) = &handed_back_before
        && earlier == build.hex()
    {
        return Settle::Escalate {
            reason: two_builds_at_work(unit, before, attempt, build, began_by),
        };
    }
    let marked = tracker::Runs::new(setup.store).hand_back_for_another_build(
        unit,
        attempt,
        &reason,
        build.hex(),
        setup.clock.now(),
    );
    if let Err(error) = marked {
        tracing::warn!(
            name: "run.not_marked_not_counted",
            unit = unit.0,
            attempt,
            why = %error,
            "run.not_marked_not_counted"
        );
    }
    Settle::Release { reason }
}

fn hand_back_not_counted(
    setup: &mut Setup<'_>,
    claim: &Claim,
    reason: String,
    cause: tracker::Cause,
) -> Settle {
    let (unit, attempt) = (claim.unit.id, claim.attempt);
    let marked = tracker::Runs::new(setup.store).do_not_count_with_cause(
        unit,
        attempt,
        &reason,
        cause,
        setup.clock.now(),
    );
    if let Err(error) = marked {
        tracing::warn!(
            name: "run.not_marked_not_counted",
            unit = unit.0,
            attempt,
            why = %error,
            "run.not_marked_not_counted"
        );
    }
    Settle::Release { reason }
}

pub fn two_builds_at_work(
    unit: UnitId,
    before: u32,
    attempt: u32,
    build: &os::Build,
    began_by: &str,
) -> String {
    format!(
        "wf build {build} handed unit {unit} back at attempt {before} for another wf build's journal, and attempt {attempt} came back to it with steps begun by {began_by}: lanes on two wf builds are working this store. Start every lane from one wf build, then requeue the unit"
    )
}

pub(crate) fn fence_site<'a>(
    settings: &'a crate::Settings,
    repo: &'a crate::Repo,
    now: jiff::Timestamp,
) -> Site<'a> {
    Site {
        git: Git::limited_to(settings.git_limit),
        gh: &settings.gh,
        repo,
        now,
    }
}

fn hold_fence(setup: &mut Setup<'_>, claim: &Claim) -> Result<Hold, Error> {
    let now = setup.clock.now();
    fence_site(&setup.settings, &setup.repo, now).hold(setup.store, claim)
}

fn forget_remarks_of_a_lost_fence(setup: &Setup<'_>, unit: UnitId) {
    let forgot = setup
        .store
        .sql()
        .map_err(tracker::Error::from)
        .and_then(|conn| tracker::fence_of(conn, unit))
        .map_err(Error::from)
        .and_then(|fence| match fence {
            Some(fence) => fence_site(&setup.settings, &setup.repo, setup.clock.now())
                .forget_its_remarks_unless_taken_over(&crate::fence::fence_key(&fence), &fence),
            None => Ok(()),
        });
    if let Err(error) = forgot {
        tracing::warn!(
            name: "pull_request.remarks_heard_refs_left",
            unit = unit.0,
            error = %error,
            "pull_request.remarks_heard_refs_left"
        );
    }
}

pub(crate) fn close_fence_pull_request(setup: &Setup<'_>, unit: UnitId, attempt: u32, how: &str) {
    let drafts = crate::fence::Drafts {
        gh: setup.settings.gh.clone(),
        repo: setup.repo.clone(),
        git_limit: setup.settings.git_limit,
    };
    let closed = drafts.close(
        setup.store,
        unit,
        &format!("wf unit {unit} ended without this pull request: {how}"),
        setup.clock.now(),
    );
    match closed {
        Ok(Some(closed)) => tracing::info!(
            name: "fence.closed",
            unit = unit.0,
            attempt,
            number = closed.number,
            url = closed.url,
            "fence.closed"
        ),
        Ok(None) => {}
        Err(error) => tracing::warn!(
            name: "fence.not_closed",
            unit = unit.0,
            attempt,
            why = %error,
            "fence.not_closed"
        ),
    }
}

fn keep_left_work(
    setup: &Setup<'_>,
    claim: &Claim,
    ended: &Result<Outcome, Stop>,
) -> Result<bool, Error> {
    let how = match settle_of(ended) {
        Settle::Finish { note, .. } | Settle::HandedOff { note } => note,
        Settle::Release { reason } | Settle::Escalate { reason } => reason,
        Settle::SetAside { note } | Settle::Drop { note } => note,
        Settle::Suspended { .. } | Settle::Nothing => return Ok(true),
    };
    let unit = &claim.unit;
    let git =
        Git::limited_to(setup.settings.git_limit).in_trees_of(setup.store, unit.id, claim.attempt);
    let path = work_tree(&setup.state_dir, unit.id, claim.attempt);
    let _trees = hold_trees(&setup.state_dir)?;
    if !is_whole_work_tree(&git, &setup.repo.root, &path)? {
        return Ok(true);
    }
    if matches!(
        settle_of(ended),
        Settle::Release { .. } | Settle::Escalate { .. } | Settle::SetAside { .. }
    ) && let Err(error) =
        crate::left_behind::can_remove_after_commit(setup.store, &git, unit.id, &path)
    {
        if !matches!(error, Error::WorkOffBranch { .. }) {
            return Err(error);
        }
        tracing::warn!(
            name: "run.work_tree_kept",
            unit = unit.id.0,
            attempt = claim.attempt,
            path = %path.display(),
            why = %error,
            "run.work_tree_kept"
        );
        return Ok(false);
    }
    let message = left_work_message(
        &left_work_title(setup.store, &git, &path, unit, claim.attempt)?,
        claim.attempt,
        &format!("whose program ended ({how})"),
    );
    let commits = setup
        .repo
        .commits
        .for_left_work(setup.store, unit.id, claim.attempt)?;
    if git.with_commits(&commits).commit_all(&path, &message)? {
        tracing::info!(
            name: "run.kept_left_work",
            unit = unit.id.0,
            attempt = claim.attempt,
            commit = git.head(&path)?,
            "run.kept_left_work"
        );
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{Settle, settle_of};
    use crate::{Error, HandedOff, Landed, Outcome, Stop};
    use tracker::UnitId;

    #[test]
    fn every_ending_maps_to_one_tracker_call() {
        let text = String::from;
        let table: Vec<(Result<Outcome, Stop>, Settle)> = vec![
            (
                Ok(Outcome::Landed(Landed {
                    commit: text("abc"),
                    merged_files: None,
                })),
                Settle::Finish {
                    note: text("landed abc"),
                    value: None,
                },
            ),
            (
                Ok(Outcome::HandedOff(HandedOff {
                    candidate: tracker::CandidateId(4),
                    commit: text("abc"),
                })),
                Settle::HandedOff {
                    note: text("handed off candidate 4 at abc"),
                },
            ),
            (
                Ok(Outcome::HandedBack { why: text("later") }),
                Settle::Release {
                    reason: text("later"),
                },
            ),
            (
                Ok(Outcome::Cant {
                    why: text("no api"),
                }),
                Settle::Escalate {
                    reason: text("can't: no api"),
                },
            ),
            (
                Ok(Outcome::Needs {
                    question: text("which?"),
                }),
                Settle::Escalate {
                    reason: text("needs: which?"),
                },
            ),
            (Err(Stop::ClaimLost), Settle::Nothing),
            (
                Ok(Outcome::SetAside {
                    note: text("the owner closed it"),
                }),
                Settle::SetAside {
                    note: text("set aside: the owner closed it"),
                },
            ),
            (
                Err(Stop::Broken(crate::Error::StartMissing {
                    unit: tracker::UnitId(3),
                    commit: text("0123"),
                })),
                Settle::Escalate {
                    reason: text(
                        "unit 3 starts from commit 0123, which is not in the checkout: fetch it, or drop the unit and add it again with a --from that resolves here",
                    ),
                },
            ),
            (
                Err(Stop::NoProgram {
                    kind: text("review"),
                }),
                Settle::Escalate {
                    reason: text("no program for kind review"),
                },
            ),
            (
                Err(Stop::GatherFailed {
                    name: text("inputs.md"),
                    why: text("no such reference table"),
                    cause: tracker::Cause::Unclassified,
                }),
                Settle::Escalate {
                    reason: text("gathering inputs.md failed: no such reference table"),
                },
            ),
            (
                Err(Stop::Diverged {
                    seq: 1,
                    unit: UnitId(7),
                    attempt: 2,
                    effect: 31,
                    journal: text("session {}"),
                    program: text("check {}"),
                    hint: String::new(),
                }),
                Settle::Escalate {
                    reason: text(
                        "the program diverged from its journal: step 1 of unit 7 attempt 2, journaled as effect 31, diverged from the journal: the journal has session {}, the program asked for check {}",
                    ),
                },
            ),
            (
                Err(Stop::OutsideScope {
                    scope: text("zelda"),
                    why: text("changed files outside the scope zelda: src/lib.rs"),
                }),
                Settle::Release {
                    reason: text("changed files outside the scope zelda: src/lib.rs"),
                },
            ),
            (
                Err(Stop::Broken(Error::LandsThroughItsScope {
                    called: "cx.land",
                })),
                Settle::Escalate {
                    reason: text(
                        "a factory with scopes lands each unit through its scope's lander: call cx.hand_off, not cx.land, under a claim",
                    ),
                },
            ),
            (
                Err(Stop::FromAnotherBuild {
                    seq: 1,
                    began_by: text("wf build 000000000000"),
                    build: os::Build::of(b"next"),
                    journal: text("session {}"),
                    program: text("check {}"),
                }),
                Settle::Release {
                    reason: format!(
                        "step 1 was begun by wf build 000000000000 and does not replay on wf build {}, so it is handed back without counting: the journal has session {{}}, this wf build asks for check {{}}. A program that adds a reading takes it with cx.observe_unless_begun_without, and attempts begun without it go on",
                        os::Build::of(b"next")
                    ),
                },
            ),
            (
                Err(Stop::Broken(Error::MovedOn)),
                Settle::Release {
                    reason: text("this session's unit has moved on: nothing was recorded"),
                },
            ),
        ];
        for (ended, expected) in table {
            assert_eq!(settle_of(&ended), expected, "{ended:?}");
        }
    }
}
