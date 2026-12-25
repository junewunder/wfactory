use std::collections::BTreeSet;
use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use machines::plan_try::{Event, State};
use machines::{Illegal, Machine, step};
use serde::{Deserialize, Serialize};
use store::Store;

use crate::usage::{
    Pause, PauseLevel, Plan, PlanWithLevel, Usage, change_usage, legal, read_usage,
};
use crate::{Cx, Error, Settings, Setup};

pub const PLAN_TRY_EVERY: SignedDuration = SignedDuration::from_hours(1);
const ANOTHER_LANE_TAKES_IT_AFTER: SignedDuration = SignedDuration::from_mins(10);
const ITS_LANE_STARTS_WITHIN: SignedDuration = SignedDuration::from_mins(9);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanTry {
    pub by: String,
    pub at: Timestamp,
    #[serde(default)]
    pub started: bool,
}

impl PlanTry {
    fn next(&self) -> Timestamp {
        let wait = match self.started {
            true => PLAN_TRY_EVERY,
            false => ANOTHER_LANE_TAKES_IT_AFTER,
        };
        self.at.saturating_add(wait).unwrap_or(self.at)
    }

    fn held_by(&self, by: &str) -> bool {
        !self.started && self.by == by
    }
}

#[derive(Debug, Clone, Copy)]
struct Refusal {
    until: Timestamp,
    read_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MayTry {
    No,
    Holds,
    Takes,
}

impl Usage {
    pub fn plan_try(&self) -> State {
        match &self.plan_try {
            Some(held) if !held.started => State::Held,
            Some(_) => State::Started,
            None => State::INITIAL,
        }
    }

    fn try_moved(&mut self, event: Event, to: Option<PlanTry>) -> Result<bool, Illegal> {
        let from = self.plan_try();
        let state = step(from, event)?;
        let lane = to.as_ref().or(self.plan_try.as_ref());
        tracing::debug!(
            name: "plan_try.moved",
            machine = State::NAME,
            from = %from,
            event = %event,
            to = %state,
            by = lane.map(|lane| lane.by.as_str()),
            at = lane.map(|lane| lane.at.to_string()),
            "plan_try.moved"
        );
        self.plan_try = to;
        Ok(true)
    }

    fn refusal(&self, now: Timestamp) -> Option<Refusal> {
        [self.five_hour, self.seven_day]
            .into_iter()
            .flatten()
            .filter(|reading| reading.window.refused && reading.window.resets_at > now)
            .map(|reading| Refusal {
                until: reading.window.resets_at,
                read_at: reading.read_at,
            })
            .reduce(|one, other| Refusal {
                until: one.until.max(other.until),
                read_at: one.read_at.max(other.read_at),
            })
    }

    pub(crate) fn next_try(
        &self,
        now: Timestamp,
        held_until: Option<Timestamp>,
    ) -> Option<Timestamp> {
        let refusal = self.refusal(now)?;
        let after_refusal = refusal.read_at.saturating_add(PLAN_TRY_EVERY).ok();
        let after_try = self.plan_try.as_ref().map(PlanTry::next);
        let next = after_refusal.max(after_try).max(held_until)?;
        (refusal.until.duration_since(next.max(now)) > PLAN_TRY_EVERY).then_some(next)
    }

    fn may_try(&self, by: &str, now: Timestamp, level: &PauseLevel) -> MayTry {
        let usage = self.trusted(now);
        let holds =
            usage
                .plan_try
                .as_ref()
                .zip(usage.refusal(now))
                .is_some_and(|(held, refusal)| {
                    held.held_by(by)
                        && refusal.read_at <= held.at
                        && now.duration_since(held.at) < ITS_LANE_STARTS_WITHIN
                });
        if holds && usage.only_refused(now, level) {
            return MayTry::Holds;
        }
        let due = usage
            .pause(now, level.clone())
            .and_then(|pause| pause.next_try)
            .is_some_and(|next| next <= now);
        if due { MayTry::Takes } else { MayTry::No }
    }

    fn take_try(&mut self, by: &str, now: Timestamp) -> Result<bool, Illegal> {
        self.try_moved(
            Event::Take,
            Some(PlanTry {
                by: by.to_owned(),
                at: now,
                started: false,
            }),
        )
    }

    fn start_try(&mut self, by: &str, launched_at: Timestamp) -> Result<bool, Illegal> {
        if !self.plan_try.as_ref().is_some_and(|held| held.held_by(by)) {
            return Ok(false);
        }
        self.try_moved(
            Event::Start,
            Some(PlanTry {
                by: by.to_owned(),
                at: launched_at,
                started: true,
            }),
        )
    }

    fn give_back_try(&mut self, by: &str) -> Result<bool, Illegal> {
        if !self.plan_try.as_ref().is_some_and(|held| held.held_by(by)) {
            return Ok(false);
        }
        self.try_moved(Event::GiveBack, None)
    }

    pub(crate) fn end_try_with_its_refusal(&mut self, now: Timestamp) -> Result<bool, Illegal> {
        if self.plan_try.is_none() || self.refusal(now).is_some() {
            return Ok(false);
        }
        self.try_moved(Event::RefusalEnded, None)
    }

    fn served_since(&mut self, launched_at: Timestamp, now: Timestamp) -> Result<bool, Illegal> {
        let mut lifted = false;
        for reading in [&mut self.five_hour, &mut self.seven_day] {
            if reading.is_some_and(|kept| {
                kept.window.refused && kept.window.resets_at > now && kept.read_at <= launched_at
            }) {
                *reading = None;
                lifted = true;
            }
        }
        self.end_try_with_its_refusal(now)?;
        Ok(lifted)
    }
}

impl PlanWithLevel {
    fn takes_try(&self, settings: &Settings, by: &str, now: Timestamp) -> bool {
        let Some(file) = settings
            .usage_file
            .as_ref()
            .map(|file| self.plan.file(file))
        else {
            return false;
        };
        match read_usage(&file).may_try(by, now, &self.level) {
            MayTry::No => return false,
            MayTry::Holds => return true,
            MayTry::Takes => {}
        }
        let mut tries = false;
        let kept = change_usage(&file, |usage| {
            let may = usage.may_try(by, now, &self.level);
            let took = may == MayTry::Takes && legal(usage.take_try(by, now));
            tries = took || may == MayTry::Holds;
            took
        });
        if let Err(error) = kept {
            warn_not_kept(&file, &error);
            return false;
        }
        tries
    }
}

fn warn_not_kept(path: &Path, error: &Error) {
    tracing::warn!(name: "plan_try.not_kept", path = %path.display(), why = %error, "plan_try.not_kept");
}

pub(crate) fn tries_as(store: &Store, settings: &Settings) -> String {
    format!("{} of {}", settings.holder, store.id())
}

pub(crate) fn pause_unless_it_tries(
    plan: Option<&PlanWithLevel>,
    missing: Option<Pause>,
    settings: &Settings,
    by: &str,
    now: Timestamp,
) -> Option<Pause> {
    let pause = plan.and_then(|plan| plan.pause(settings, now));
    if pause.is_some()
        && missing.is_none()
        && plan.is_some_and(|plan| plan.takes_try(settings, by, now))
    {
        return None;
    }
    longest(pause, missing)
}

pub(crate) fn longest(pause: Option<Pause>, missing: Option<Pause>) -> Option<Pause> {
    pause
        .into_iter()
        .chain(missing)
        .max_by_key(|pause| pause.until)
}

pub(crate) fn give_back(setup: &Setup<'_>) {
    let Some(base) = &setup.settings.usage_file else {
        return;
    };
    let by = tries_as(setup.store, &setup.settings);
    let named = setup.named_workers.values().map(|worker| worker.plan());
    let plans: BTreeSet<Plan> = named.chain([setup.worker.plan()]).flatten().collect();
    for file in plans.into_iter().map(|plan| plan.file(base)) {
        let holds = |usage: &Usage| {
            usage
                .plan_try
                .as_ref()
                .is_some_and(|held| held.held_by(&by))
        };
        if holds(&read_usage(&file))
            && let Err(error) = change_usage(&file, |usage| legal(usage.give_back_try(&by)))
        {
            warn_not_kept(&file, &error);
        }
    }
}

impl Cx<'_> {
    pub(crate) fn session_is_a_try(&self, plan: Option<Plan>, launched_at: Timestamp) -> bool {
        let Some(file) = plan
            .zip(self.settings.usage_file.as_ref())
            .map(|(plan, base)| plan.file(base))
        else {
            return false;
        };
        let by = tries_as(self.store, self.settings);
        let is_this = |usage: &Usage| {
            usage.plan_try.as_ref().is_some_and(|tried| {
                tried.started
                    && tried.by == by
                    && tried.at.as_millisecond() == launched_at.as_millisecond()
            })
        };
        let kept = read_usage(&file);
        if kept.plan_try.as_ref().is_none_or(|held| !held.held_by(&by)) {
            return is_this(&kept);
        }
        let mut tries = false;
        if let Err(error) = change_usage(&file, |usage| {
            let started = legal(usage.start_try(&by, launched_at));
            tries = is_this(usage);
            started
        }) {
            warn_not_kept(&file, &error);
        }
        tries
    }

    pub(crate) fn served_since(&self, plan: Option<Plan>, launched_at: Timestamp) {
        let now = self.clock.now();
        self.keep_in_usage_file(plan, |path| {
            if read_usage(path).refusal(now).is_none() {
                return Ok(());
            }
            change_usage(path, |usage| legal(usage.served_since(launched_at, now)))
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use jiff::{SignedDuration, Timestamp};
    use machines::plan_try::State;

    use super::{PLAN_TRY_EVERY, pause_unless_it_tries};
    use crate::usage::{
        Pause, Plan, PlanWithLevel, RateLimits, Reading, SessionRan, Usage, Window, change_usage,
        read_usage, take_last_reading, take_limit_hit,
    };

    const HOUR: i64 = 60;
    const DAY: i64 = 24 * HOUR;

    fn at(minutes: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + minutes * 60).unwrap()
    }

    fn window(refused: bool, resets_at: Timestamp) -> Window {
        Window {
            used_percent: if refused { 100 } else { 20 },
            resets_at,
            refused,
        }
    }

    struct Machine {
        _dir: tempfile::TempDir,
        settings: crate::Settings,
        file: std::path::PathBuf,
    }

    impl Machine {
        fn refused_for_the_week_until(resets_at: Timestamp) -> Machine {
            let dir = tempfile::tempdir().unwrap();
            let base = dir.path().join("usage.json");
            let mut settings = crate::Settings::new(
                "lane-1",
                Vec::new(),
                os::Build::of(b"build"),
                crate::Gh::on(crate::VirtualClock::new(jiff::Timestamp::UNIX_EPOCH)),
            );
            settings.usage_file = Some(base.clone());
            let file = Plan::Claude.file(&base);
            change_usage(&file, |usage| {
                usage.seven_day = Some(Reading {
                    window: window(true, resets_at),
                    read_at: at(0),
                });
                true
            })
            .unwrap();
            Machine {
                _dir: dir,
                settings,
                file,
            }
        }

        fn tries(&self, by: &str, now: Timestamp) -> bool {
            self.paused(by, now, None).is_none()
        }

        fn paused(&self, by: &str, now: Timestamp, missing: Option<Pause>) -> Option<Pause> {
            let plan = PlanWithLevel {
                plan: Plan::Claude,
                level: self.settings.pause_below.into(),
            };
            pause_unless_it_tries(Some(&plan), missing, &self.settings, by, now)
        }

        fn next_try(&self, now: Timestamp) -> Option<Timestamp> {
            read_usage(&self.file).pause(now, 8)?.next_try
        }

        fn change(&self, change: impl FnOnce(&mut Usage) -> bool) {
            change_usage(&self.file, change).unwrap();
        }
    }

    #[test]
    fn one_of_many_lanes_that_ask_at_once_takes_the_try_an_hour_after_the_refusal() {
        let machine = Machine::refused_for_the_week_until(at(4 * DAY));
        assert_eq!(machine.next_try(at(1)), Some(at(HOUR)));
        assert!(!machine.tries("one", at(HOUR - 1)));
        let took = AtomicU32::new(0);
        std::thread::scope(|scope| {
            for lane in 0..8 {
                let (machine, took) = (&machine, &took);
                scope.spawn(move || {
                    if machine.tries(&format!("lane {lane}"), at(HOUR)) {
                        took.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
        });
        assert_eq!(took.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_held_try_passes_on_when_its_lane_starts_nothing_and_a_started_one_only_after_an_hour() {
        let machine = Machine::refused_for_the_week_until(at(4 * DAY));
        assert!(machine.tries("one", at(HOUR)));
        assert!(machine.tries("one", at(HOUR + 8)), "it still holds it");
        assert!(!machine.tries("two", at(HOUR + 9)));
        assert!(!machine.tries("one", at(HOUR + 9)), "too late to start");
        assert!(machine.tries("two", at(HOUR + 10)));
        machine.change(|usage| usage.start_try("two", at(HOUR + 12)).unwrap());
        assert_eq!(machine.next_try(at(HOUR + 13)), Some(at(2 * HOUR + 12)));
        for lane in ["one", "two"] {
            assert!(!machine.tries(lane, at(2 * HOUR + 11)), "{lane}");
        }
        assert!(machine.tries("one", at(2 * HOUR + 12)));
        machine.change(|usage| usage.give_back_try("one").unwrap());
        assert!(machine.tries("two", at(2 * HOUR + 12)), "it was given back");
    }

    #[test]
    fn a_window_with_an_hour_or_less_left_is_waited_out() {
        let machine = Machine::refused_for_the_week_until(at(2 * HOUR + 5));
        assert_eq!(machine.next_try(at(1)), Some(at(HOUR)));
        assert_eq!(machine.next_try(at(HOUR + 5)), None);
        assert!(!machine.tries("one", at(HOUR + 5)));
        assert!(machine.tries("one", at(HOUR + 4)));
        assert!(
            machine.tries("one", at(HOUR + 6)),
            "a lane that holds the try may still start it"
        );
    }

    #[test]
    fn a_try_waits_for_whatever_else_pauses_the_lanes() {
        let machine = Machine::refused_for_the_week_until(at(4 * DAY));
        let missing = Pause::new(at(HOUR + 30), String::from("the program is missing"));
        assert!(machine.paused("one", at(HOUR), Some(missing)).is_some());
        assert_eq!(read_usage(&machine.file).plan_try(), State::Untried);
        let low = Window {
            used_percent: 95,
            ..window(false, at(3 * HOUR))
        };
        machine.change(|usage| {
            usage.five_hour = Some(Reading {
                window: low,
                read_at: at(0),
            });
            true
        });
        assert!(!machine.tries("one", at(HOUR)));
        assert_eq!(machine.next_try(at(HOUR)), Some(at(3 * HOUR)));
        take_limit_hit(&machine.file, "limit", at(3 * HOUR), at(3 * HOUR)).unwrap();
        assert!(!machine.tries("one", at(3 * HOUR)));
        assert!(machine.tries("one", at(3 * HOUR + 30)));
    }

    #[test]
    fn a_refused_five_hour_window_is_tried_though_none_of_it_is_left() {
        let machine = Machine::refused_for_the_week_until(at(0));
        machine.change(|usage| {
            usage.five_hour = Some(Reading {
                window: window(true, at(4 * HOUR)),
                read_at: at(0),
            });
            true
        });
        assert!(machine.tries("one", at(HOUR)));
        machine.change(|usage| usage.start_try("one", at(HOUR)).unwrap());
        machine.change(|usage| usage.served_since(at(HOUR), at(HOUR)).unwrap());
        let served = read_usage(&machine.file);
        assert_eq!(served.pause(at(HOUR), 8), None);
        assert_eq!(served.plan_try(), State::Untried);
    }

    #[test]
    fn only_a_session_launched_after_the_refusal_shows_that_it_ended() {
        let machine = Machine::refused_for_the_week_until(at(4 * DAY));
        let last = RateLimits {
            five_hour: None,
            seven_day: Some(window(false, at(4 * DAY))),
        };
        let ends = |launched_at: Timestamp, ended_at: Timestamp| {
            let ran = SessionRan {
                launched_at,
                ended_at,
                was_served: true,
            };
            take_last_reading(Plan::Claude, &machine.file, &last, ran, ended_at).unwrap();
        };
        machine.change(|usage| usage.served_since(at(-5), at(5)).unwrap());
        ends(at(-5), at(5));
        assert_eq!(machine.next_try(at(5)), Some(at(0) + PLAN_TRY_EVERY));
        ends(at(HOUR), at(HOUR) + SignedDuration::from_mins(5));
        assert_eq!(read_usage(&machine.file).pause(at(HOUR + 5), 8), None);
    }
}
