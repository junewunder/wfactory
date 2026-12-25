use std::collections::BTreeSet;

use anyhow::Context;
use jiff::Timestamp;
use jobs::{Job, JobId};
use machines::unit::State;
use serde::Serialize;
use store::Store;
use tracker::{On, Tracker, Transition, Unit, UnitId};

use crate::unit_stands;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Next {
    Take,
    HeldHere,
    WaitAgain,
    Leave,
}

#[derive(Debug, Serialize)]
pub(super) struct UnitAfterTheWait {
    unit: UnitId,
    title: String,
    next: Next,
    stands: String,
}

pub(super) fn check_there_is(store: &mut Store, id: UnitId) -> anyhow::Result<()> {
    Tracker::new(store)
        .show(id)
        .map(drop)
        .context("--then-take names a unit that cannot be read")
}

impl UnitAfterTheWait {
    pub(super) fn read(
        store: &mut Store,
        id: UnitId,
        ended: &[Job],
        running: &[Job],
        this_session: Option<&str>,
        now: Timestamp,
    ) -> anyhow::Result<UnitAfterTheWait> {
        let tracker = Tracker::new(store);
        let (unit, history) = tracker.show(id)?;
        let wait = tracker.wait_of(id, now)?;
        let still_running: BTreeSet<JobId> = running.iter().map(|job| job.id).collect();
        let (next, stands) = match (&unit.state, &wait) {
            (State::Waiting, Some(wait)) if !wait.over => {
                let going: Vec<&On> = wait
                    .things
                    .iter()
                    .filter(|thing| !thing.stands.ended())
                    .map(|thing| &thing.on)
                    .collect();
                let named = going
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let waits_for_these = going
                    .iter()
                    .any(|on| matches!(on, On::Job(job) if still_running.contains(job)));
                let next = if waits_for_these {
                    Next::WaitAgain
                } else {
                    Next::Leave
                };
                (next, format!("waits for {named}, which has not ended"))
            }
            (State::Waiting, _) => (Next::Take, String::from("its wait is over")),
            (State::Claimed, _)
                if held_here(&unit, &history, ended.iter().chain(running), this_session) =>
            {
                (Next::HeldHere, String::from("this session holds it"))
            }
            (state, _) => {
                let next = match state {
                    State::Queued => Next::Take,
                    _ => Next::Leave,
                };
                (next, unit_stands::of(store, &unit, &history, now)?.says)
            }
        };
        Ok(UnitAfterTheWait {
            unit: id,
            title: unit.title,
            next,
            stands,
        })
    }

    pub(super) fn in_words(&self) -> String {
        let UnitAfterTheWait {
            unit,
            title,
            next,
            stands,
        } = self;
        let about = format!("unit {unit} ({title}): {stands}.");
        match next {
            Next::Take => format!(
                "{about} Call {} with unit {unit} to go on with it. If it is refused because a lane was faster, leave the unit to that lane.",
                lane::TAKE_TOOL
            ),
            Next::HeldHere => format!(
                "{about} Call {} with unit {unit} to see what its program asks.",
                lane::TAKE_TOOL
            ),
            Next::WaitAgain => format!(
                "{about} Run this command again in the background, without the ids of jobs that ended, and leave the unit until then."
            ),
            Next::Leave => {
                format!("{about} Leave it: there is nothing for this session to do about it now.")
            }
        }
    }
}

fn held_here<'j>(
    unit: &Unit,
    history: &[Transition],
    mut waited_for: impl Iterator<Item = &'j Job>,
    this_session: Option<&str>,
) -> bool {
    let holds_it = this_session.is_some() && unit.holder.as_deref() == this_session;
    let claimed_at = history
        .iter()
        .rfind(|step| step.from != step.to)
        .map(|step| step.at);
    holds_it
        || claimed_at.is_some_and(|claimed_at| waited_for.any(|job| claimed_at <= job.launched_at))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use jiff::{SignedDuration, Timestamp};
    use jobs::{Job, Jobs};
    use store::Store;
    use tracker::{Tracker, UnitId};

    use super::{Next, UnitAfterTheWait};

    const HOLDER: &str = "claude-session-one";
    const BEFORE_THE_JOB: i64 = 100;
    const THE_JOB: i64 = 200;
    const AFTER_THE_JOB: i64 = 300;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    fn launched(store: &mut Store, dir: &std::path::Path) -> Job {
        let request = jobs::Request {
            sandbox: None,
            command: vec![String::from("count")],
            dir: dir.to_path_buf(),
            env: BTreeMap::new(),
            output_dir: dir.to_path_buf(),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            merge_check: false,
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: None,
            tag: None,
        };
        Jobs::new(store, &test_services::Scripted::new())
            .launch(&request, "test", at(THE_JOB))
            .unwrap()
    }

    fn after_the_wait(
        this_session: Option<&str>,
        stands: impl FnOnce(&mut Tracker<'_>, UnitId),
    ) -> UnitAfterTheWait {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let mut tracker = Tracker::new(&mut store);
        let id = tracker.add("Count the notes", "", "unit", at(1)).unwrap();
        stands(&mut tracker, id);
        let job = launched(&mut store, dir.path());
        UnitAfterTheWait::read(&mut store, id, &[job], &[], this_session, at(AFTER_THE_JOB))
            .unwrap()
    }

    fn claims(tracker: &mut Tracker<'_>, holder: &str, second: i64) {
        tracker
            .claim(holder, SignedDuration::from_hours(1), at(second))
            .unwrap()
            .unwrap();
    }

    #[test]
    fn a_unit_its_session_still_holds_or_took_again_is_not_left_to_another() {
        let still = after_the_wait(None, |tracker, _| claims(tracker, HOLDER, BEFORE_THE_JOB));
        assert_eq!(still.next, Next::HeldHere, "{still:?}");
        let again = after_the_wait(Some(HOLDER), |tracker, _| {
            claims(tracker, HOLDER, AFTER_THE_JOB);
        });
        assert_eq!(again.next, Next::HeldHere, "{again:?}");
    }

    #[test]
    fn a_unit_somebody_claimed_since_is_left_to_them_by_name() {
        for (holder, named) in [
            ("lane-2", "lane 2 has worked on it since"),
            ("claude-session-two", "another session has held it since"),
        ] {
            let taken = after_the_wait(Some(HOLDER), |tracker, _| {
                claims(tracker, holder, AFTER_THE_JOB);
            });
            assert_eq!(taken.next, Next::Leave, "{taken:?}");
            let says = taken.in_words();
            assert!(says.contains(named) && says.contains("Leave it"), "{says}");
            assert!(!says.contains("Call take"), "{says}");
        }
    }

    #[test]
    fn a_queued_unit_is_free_to_take_and_a_stuck_one_is_left_to_the_owner() {
        let queued = after_the_wait(Some(HOLDER), |_, _| {});
        assert_eq!(queued.next, Next::Take, "{queued:?}");
        let stuck = after_the_wait(Some(HOLDER), |tracker, id| {
            claims(tracker, "lane-2", BEFORE_THE_JOB);
            tracker
                .escalate(id, 1, "no map", at(AFTER_THE_JOB))
                .unwrap();
        });
        assert_eq!(stuck.next, Next::Leave, "{stuck:?}");
        assert!(stuck.in_words().contains("no map"), "{stuck:?}");
    }
}
