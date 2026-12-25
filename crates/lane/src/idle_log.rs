use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::lane_idle::{Event, State};
use tracker::{Claim, QueueCap, Wait};

use crate::Setup;

pub(crate) const IDLE_LOG_EVERY: SignedDuration = SignedDuration::from_mins(10);

#[derive(Debug, Clone, Copy)]
pub(crate) enum Idles<'w> {
    NothingToTake,
    EveryListedIssueHeldElsewhere { until: Timestamp },
    QueueFull(&'w Wait),
    BlockedOnOwner(&'w Wait),
    Blocked(&'w Wait),
    LeftRunning(&'w Wait),
    OnlyOtherLabels { queued: u32 },
    Waiting(&'w Wait),
    NothingFits(&'w Wait),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    NothingToTake,
    EveryListedIssueHeldElsewhere,
    QueueFull,
    BlockedOnOwner,
    Blocked,
    LeftRunning,
    OnlyOtherLabels,
    Waiting,
    NothingFits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reason {
    kind: Kind,
    cap: Option<QueueCap>,
    only_the_owner_ends_it: bool,
}

impl Idles<'_> {
    fn reason(self) -> Reason {
        let (kind, wait) = match self {
            Idles::NothingToTake => (Kind::NothingToTake, None),
            Idles::EveryListedIssueHeldElsewhere { .. } => {
                (Kind::EveryListedIssueHeldElsewhere, None)
            }
            Idles::QueueFull(wait) => (Kind::QueueFull, Some(wait)),
            Idles::BlockedOnOwner(wait) => (Kind::BlockedOnOwner, Some(wait)),
            Idles::Blocked(wait) => (Kind::Blocked, Some(wait)),
            Idles::LeftRunning(wait) => (Kind::LeftRunning, Some(wait)),
            Idles::OnlyOtherLabels { .. } => (Kind::OnlyOtherLabels, None),
            Idles::Waiting(wait) => (Kind::Waiting, Some(wait)),
            Idles::NothingFits(wait) => (Kind::NothingFits, Some(wait)),
        };
        Reason {
            kind,
            cap: match wait {
                Some(Wait::QueueFull { cap, .. } | Wait::QueueFullOnTheOwner { cap, .. }) => {
                    Some(*cap)
                }
                _ => None,
            },
            only_the_owner_ends_it: matches!(
                wait,
                Some(
                    Wait::QueueFullOnTheOwner { .. }
                        | Wait::Blocked { in_flight: 0, .. }
                        | Wait::Waiting { moving: 0, .. }
                )
            ),
        }
    }

    fn log(self, setup: &Setup<'_>, idle_ms: i64) {
        let holder = &setup.settings.holder;
        match self {
            Idles::NothingToTake => {
                tracing::info!(name: "lane.nothing_to_take", holder, idle_ms, "lane.nothing_to_take");
            }
            Idles::EveryListedIssueHeldElsewhere { until } => tracing::info!(
                name: "lane.every_listed_issue_held_elsewhere",
                holder,
                idle_ms,
                until = %until,
                "lane.every_listed_issue_held_elsewhere"
            ),
            Idles::QueueFull(wait) => {
                tracing::info!(name: "lane.queue_full", holder, idle_ms, waits = %wait, "lane.queue_full");
            }
            Idles::BlockedOnOwner(wait) => {
                tracing::info!(name: "lane.blocked_on_owner", holder, idle_ms, waits = %wait, "lane.blocked_on_owner");
            }
            Idles::Blocked(wait) => {
                tracing::info!(name: "lane.blocked", holder, idle_ms, waits = %wait, "lane.blocked");
            }
            Idles::LeftRunning(wait) => {
                tracing::info!(name: "lane.left_running", holder, idle_ms, waits = %wait, "lane.left_running");
            }
            Idles::OnlyOtherLabels { queued } => tracing::info!(
                name: "lane.only_other_labels",
                holder,
                idle_ms,
                labels = %setup.settings.labels,
                queued,
                "lane.only_other_labels"
            ),
            Idles::Waiting(wait) => {
                tracing::info!(name: "lane.waiting", holder, idle_ms, waits = %wait, "lane.waiting");
            }
            Idles::NothingFits(wait) => {
                tracing::info!(name: "lane.nothing_fits", holder, idle_ms, waits = %wait, "lane.nothing_fits");
            }
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct IdleLog {
    state: State,
    began: Option<Timestamp>,
    said: Option<(Reason, Timestamp)>,
}

impl IdleLog {
    fn took_nothing(&mut self, now: Timestamp) {
        if let Some(to) = self.state.on(Event::TookNothing) {
            self.state = to;
            self.began.get_or_insert(now);
        }
    }

    fn idle_ms(&self, now: Timestamp) -> i64 {
        self.began.map_or(0, |began| {
            i64::try_from(now.duration_since(began).as_millis()).unwrap_or(i64::MAX)
        })
    }

    fn is_due(&mut self, reason: Reason, now: Timestamp) -> bool {
        let said_lately = self
            .said
            .is_some_and(|(said, at)| said == reason && now.duration_since(at) < IDLE_LOG_EVERY);
        if !said_lately {
            self.said = Some((reason, now));
        }
        !said_lately
    }
}

pub(crate) fn idles(setup: &mut Setup<'_>, why: Idles<'_>) {
    let now = setup.clock.now();
    let log = &mut setup.watched.idle;
    log.took_nothing(now);
    if log.is_due(why.reason(), now) {
        let idle_ms = log.idle_ms(now);
        why.log(setup, idle_ms);
    }
}

pub(crate) fn idles_for_what_it_logged_itself(setup: &mut Setup<'_>) {
    let now = setup.clock.now();
    setup.watched.idle.took_nothing(now);
    setup.watched.idle.said = None;
}

pub(crate) fn took(setup: &mut Setup<'_>, claim: &Claim) {
    let now = setup.clock.now();
    let Some(to) = setup.watched.idle.state.on(Event::TookAUnit) else {
        return;
    };
    let idle_ms = setup.watched.idle.idle_ms(now);
    setup.watched.idle = IdleLog {
        state: to,
        ..IdleLog::default()
    };
    tracing::info!(
        name: "lane.idle_ended",
        machine = State::NAME,
        holder = setup.settings.holder,
        unit = claim.unit.id.0,
        attempt = claim.attempt,
        idle_ms,
        "lane.idle_ended"
    );
}
