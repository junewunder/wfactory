use wf::{
    Cause, FACTORY_ACTOR, SignedDuration, Timestamp, Tracker, Transition, UnitEvent, UnitId,
    UnitState,
};

const FIRST_WAIT: SignedDuration = SignedDuration::from_mins(10);
const MOST_REQUEUES: usize = 3;

pub fn requeue(tracker: &mut Tracker<'_>, now: Timestamp) -> Result<(), String> {
    let stuck = tracker
        .list(Some(UnitState::Stuck))
        .map_err(|error| format!("cannot list the stuck units: {error}"))?;
    let failed: Vec<String> = stuck
        .iter()
        .filter_map(|unit| {
            let error = requeue_if_due(tracker, unit.id, now).err()?;
            Some(format!("cannot requeue unit {}: {error}", unit.id))
        })
        .collect();
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}

fn requeue_if_due(
    tracker: &mut Tracker<'_>,
    unit: UnitId,
    now: Timestamp,
) -> wf::anyhow::Result<()> {
    let (_, transitions) = tracker.show(unit)?;
    if let Some(note) = due(&transitions, now) {
        tracker.requeue_by_factory(unit, &note, now)?;
    }
    Ok(())
}

fn due(transitions: &[Transition], now: Timestamp) -> Option<String> {
    let stuck = transitions
        .iter()
        .rfind(|moved| !machines::unit::leaves_the_unit_where_it_is(moved.event))
        .filter(|last| last.to == UnitState::Stuck)?;
    let fault = passing(&stuck.cause)?;
    let requeued = requeued_by_factory(transitions);
    if requeued >= MOST_REQUEUES {
        return None;
    }
    let wait = (0..requeued).fold(FIRST_WAIT, |wait, _| wait * 2);
    (now.duration_since(stuck.at) >= wait).then(|| {
        format!(
            "stuck on {fault}, which may have passed: requeue {} of {MOST_REQUEUES} by the factory",
            requeued + 1
        )
    })
}

fn requeued_by_factory(transitions: &[Transition]) -> usize {
    transitions
        .iter()
        .rev()
        .filter(|moved| moved.event == UnitEvent::Requeue)
        .take_while(|requeue| requeue.actor == FACTORY_ACTOR)
        .count()
}

fn passing(cause: &Cause) -> Option<&'static str> {
    match cause {
        Cause::Network => Some("a network failure"),
        Cause::GithubRateLimit => Some("GitHub's rate limit"),
        Cause::StoreLock => Some("a store lock"),
        Cause::AnotherBuild
        | Cause::ProviderLimit
        | Cause::ProviderUnreachable
        | Cause::ProviderSignIn
        | Cause::StopTime
        | Cause::Disk
        | Cause::Harness
        | Cause::FixRounds
        | Cause::ConflictRounds
        | Cause::MovedBaseRounds
        | Cause::BaseKeptMoving
        | &Cause::NeedsOperator
        | Cause::MissingCheckProgram { .. }
        | Cause::Named(_)
        | Cause::Unclassified => None,
    }
}

#[cfg(test)]
mod tests {
    use store::Store;
    use tracker::{HandOff, LanderTakes};
    use wf::json;

    use super::*;
    use crate::providers::tests::support::seeded;

    struct Queue {
        dir: tempfile::TempDir,
        unit: UnitId,
    }

    fn at(minute: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
    }

    impl Queue {
        fn new() -> Queue {
            let dir = tempfile::tempdir().unwrap();
            seeded::store_at(&dir.path().join("state.db"));
            let mut queue = Queue {
                dir,
                unit: UnitId(0),
            };
            queue.unit = queue.with(|tracker| tracker.add("fetch", "", "issue", at(0)).unwrap());
            queue
        }

        fn with<T>(&self, work: impl FnOnce(&mut Tracker<'_>) -> T) -> T {
            let path = self.dir.path().join("state.db");
            let mut store = Store::open(&path, uuid::Uuid::from_u128(1)).unwrap();
            work(&mut Tracker::new(&mut store))
        }

        fn claim(&self, minute: i64) -> u32 {
            let ttl = SignedDuration::from_mins(5);
            self.with(|tracker| tracker.claim("lane", ttl, at(minute)).unwrap().unwrap())
                .attempt
        }

        fn sticks(&self, cause: Cause, minute: i64) {
            let attempt = self.claim(minute);
            self.with(|tracker| {
                tracker
                    .escalate_with_cause(self.unit, attempt, "it failed", cause, at(minute))
                    .unwrap()
            });
        }

        fn sticks_landing(&self, cause: Cause, minute: i64) {
            let attempt = self.claim(minute);
            let hand_off = HandOff {
                commit: "c0".into(),
                base: "b0".into(),
                checked: json!({}),
                checks: json!([]),
                scope: None,
            };
            self.with(|tracker| {
                let (_, candidate) = tracker
                    .hand_off(self.unit, attempt, &hand_off, at(minute))
                    .unwrap();
                tracker
                    .take(at(minute), None, &LanderTakes::Every)
                    .unwrap()
                    .unwrap();
                tracker
                    .escalate_landing(
                        self.unit,
                        candidate,
                        &json!({}),
                        "it failed",
                        cause,
                        at(minute),
                    )
                    .unwrap()
            });
        }

        fn requeues_at(&self, minute: i64) -> bool {
            self.with(|tracker| {
                requeue(tracker, at(minute)).unwrap();
                tracker.show(self.unit).unwrap().0.state == UnitState::Queued
            })
        }

        fn last(&self) -> Transition {
            self.with(|tracker| tracker.show(self.unit).unwrap().1.pop().unwrap())
        }
    }

    #[test]
    fn a_network_fault_is_requeued_three_times_with_a_doubling_wait() {
        let queue = Queue::new();
        for (stuck_at, wait, count) in [(0, 10, 1), (100, 20, 2), (200, 40, 3)] {
            queue.sticks(Cause::Network, stuck_at);
            assert!(!queue.requeues_at(stuck_at + wait - 1), "requeue {count}");
            assert!(queue.requeues_at(stuck_at + wait), "requeue {count}");
            let requeued = queue.last();
            assert_eq!(requeued.actor, FACTORY_ACTOR);
            assert_eq!(
                requeued.note,
                format!(
                    "stuck on a network failure, which may have passed: requeue {count} of 3 by the factory"
                )
            );
        }
        queue.sticks(Cause::Network, 300);
        assert!(!queue.requeues_at(100_000));
    }

    #[test]
    fn getting_further_between_sticks_does_not_start_the_count_again() {
        let queue = Queue::new();
        queue.sticks(Cause::Network, 0);
        assert!(queue.requeues_at(10));
        queue.sticks_landing(Cause::Network, 100);
        assert!(!queue.requeues_at(119));
        assert!(queue.requeues_at(120));
        queue.sticks(Cause::Network, 200);
        assert!(!queue.requeues_at(239));
        assert!(queue.requeues_at(240));
        queue.sticks_landing(Cause::Network, 300);
        assert!(!queue.requeues_at(100_000));
    }

    #[test]
    fn a_requeue_by_anyone_else_starts_the_count_and_the_wait_again() {
        let queue = Queue::new();
        for stuck_at in [0, 100, 200] {
            queue.sticks(Cause::GithubRateLimit, stuck_at);
            assert!(queue.requeues_at(stuck_at + 40));
        }
        queue.sticks(Cause::GithubRateLimit, 300);
        queue.with(|tracker| tracker.requeue(queue.unit, "looked", at(301)).unwrap());
        queue.sticks(Cause::GithubRateLimit, 400);
        assert!(!queue.requeues_at(409));
        assert!(queue.requeues_at(410));
        assert!(queue.last().note.contains("requeue 1 of 3"));
    }

    #[test]
    fn a_note_on_a_unit_neither_stops_nor_delays_its_requeue() {
        let queue = Queue::new();
        queue.sticks(Cause::Network, 0);
        queue.with(|tracker| {
            tracker
                .note(queue.unit, "restarted the proxy", at(9))
                .unwrap()
        });
        assert!(queue.requeues_at(10));
    }

    #[test]
    fn only_a_fault_that_passes_by_itself_is_requeued() {
        for (cause, requeued) in [
            (Cause::Network, true),
            (Cause::GithubRateLimit, true),
            (Cause::StoreLock, true),
            (Cause::AnotherBuild, false),
            (Cause::ProviderLimit, false),
            (Cause::ProviderUnreachable, false),
            (Cause::ProviderSignIn, false),
            (Cause::StopTime, false),
            (Cause::Disk, false),
            (Cause::Harness, false),
            (Cause::Unclassified, false),
        ] {
            let queue = Queue::new();
            queue.sticks(cause.clone(), 0);
            assert_eq!(queue.requeues_at(100_000), requeued, "{cause:?}");
        }
    }

    #[test]
    fn a_unit_stuck_on_its_own_cause_after_a_passing_fault_is_left_alone() {
        let queue = Queue::new();
        queue.sticks(Cause::Network, 0);
        assert!(queue.requeues_at(10));
        queue.sticks(Cause::Unclassified, 100);
        assert!(!queue.requeues_at(100_000));
    }
}
