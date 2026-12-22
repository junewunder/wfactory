use jiff::{SignedDuration, Timestamp};
use jobs::Jobs;
use tracker::{On, Standing, Tracker, WAIT_STEP, WaitInput, Woke};

use crate::{Cx, Error, Fence, Stop};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wait {
    pub on: Vec<On>,
    pub wake_on_stalled: bool,
    pub give_up_after: Option<SignedDuration>,
}

impl Wait {
    pub fn on(things: impl IntoIterator<Item = On>) -> Wait {
        Wait {
            on: things.into_iter().collect(),
            ..Wait::default()
        }
    }
}

pub const WAIT_ON_NOTHING: &str = "a wait names at least one unit, question, job, probe or time: a wait on nothing would never end";
pub const LANDING_DOES_NOT_WAIT: &str =
    "a landing does not wait: wait before handing the candidate off";

fn refused(error: tracker::Error) -> Stop {
    match error {
        tracker::Error::Sqlite(_) | tracker::Error::Store(_) => Stop::Broken(Error::Tracker(error)),
        other => Stop::WaitRefused {
            why: other.to_string(),
        },
    }
}

impl Cx<'_> {
    pub fn wait_on(&mut self, wait: Wait) -> Result<Woke, Stop> {
        if wait.on.is_empty() {
            return Err(Stop::WaitRefused {
                why: String::from(WAIT_ON_NOTHING),
            });
        }
        if self.fence != Fence::Claim {
            return Err(Stop::WaitRefused {
                why: String::from(LANDING_DOES_NOT_WAIT),
            });
        }
        tracker::refuse_unregistered(&wait.on, &self.settings.probes).map_err(refused)?;
        let input = WaitInput {
            on: tracker::resolve_wait(self.store.sql()?, &wait.on).map_err(refused)?,
            wake_on_stalled: wait.wake_on_stalled,
            give_up_after: wait.give_up_after,
        };
        self.step(WAIT_STEP, &input, |cx, _| {
            let now = cx.clock.now();
            tracker::refuse_wait_cycle(cx.store.sql()?, cx.unit.id, &input.on).map_err(refused)?;
            cx.observe_waited_jobs(&input.on, now)?;
            let waiting = tracker::wait_of(cx.store.sql()?, cx.unit.id, now)
                .map_err(Error::from)?
                .ok_or(Stop::ClaimLost)?;
            if waiting.over {
                tracing::info!(
                    name: "wait.over",
                    unit = cx.unit.id.0,
                    attempt = cx.attempt,
                    gave_up = waiting.gave_up,
                    "wait.over"
                );
                return Ok(waiting.woke());
            }
            let note = format!(
                "waits on {}",
                waiting
                    .things
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            );
            Tracker::new(cx.store)
                .suspend(cx.unit.id, cx.attempt, &note, now)
                .map_err(Stop::from_fence)?;
            cx.suspended = Some(note.clone());
            tracing::info!(
                name: "wait.suspended",
                unit = cx.unit.id.0,
                attempt = cx.attempt,
                on = note,
                "wait.suspended"
            );
            Err(Stop::Suspended { on: note })
        })
    }

    pub fn wait_for_all(
        &mut self,
        things: impl IntoIterator<Item = On>,
    ) -> Result<Vec<Standing>, Stop> {
        let mut ended = Vec::new();
        let mut left: Vec<On> = things.into_iter().collect();
        while !left.is_empty() {
            let woke = self.wait_on(Wait::on(left))?;
            left = woke.going().map(|thing| thing.on.clone()).collect();
            ended.extend(woke.ended().cloned());
        }
        Ok(ended)
    }

    fn observe_waited_jobs(&mut self, on: &[On], now: Timestamp) -> Result<(), Stop> {
        for thing in on {
            if let On::Job(id) = thing {
                let job = Jobs::new(self.store, self.os)
                    .observe(*id, now)
                    .map_err(Error::from)?;
                if let Some(gh) = self.started_gh.get(id) {
                    let past_its_limit =
                        jobs::stopped_past_limit(self.store.sql()?, *id).map_err(Error::from)?;
                    gh.job_ended(&job, past_its_limit)?;
                }
            }
        }
        Ok(())
    }
}
