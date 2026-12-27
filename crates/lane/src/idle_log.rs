use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::lane_idle::{Event, State};
use tracker::{Claim, LabelFilter, PassedOverForLevel, QueueCap, RunId, Wait};

use crate::Setup;
use crate::claim_hold::ClaimHolds;

pub(crate) const IDLE_LOG_EVERY: SignedDuration = SignedDuration::from_mins(10);

#[derive(Debug, Clone, Copy)]
pub(crate) enum Idles<'w> {
    NothingToTake,
    EveryListedIssueHeldElsewhere {
        until: Timestamp,
    },
    QueueFull(&'w Wait),
    BlockedOnOwner(&'w Wait),
    Blocked(&'w Wait),
    LeftRunning(&'w Wait),
    ApprovedByOthers {
        count: usize,
    },
    OnlyOtherLabels {
        queued: u32,
    },
    Waiting(&'w Wait),
    NothingFits(&'w Wait),
    UnderTheirLevel(&'w Wait),
    StopsClaiming {
        run: RunId,
        why: &'w str,
    },
    FinishesWaits,
    RunMoves(&'w Wait),
    ClaimsHeld(&'w ClaimHolds),
    WaitsOutAnOutage {
        until: Timestamp,
        why: &'w str,
    },
    TakeWaitsOutGithub {
        kind: &'w str,
        until: Timestamp,
        why: &'w str,
    },
    TakeFailed {
        kind: &'w str,
        error: &'w str,
    },
    TakeUnanswered {
        kind: &'w str,
        error: &'w str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    NothingToTake,
    EveryListedIssueHeldElsewhere,
    QueueFull,
    BlockedOnOwner,
    Blocked,
    LeftRunning,
    ApprovedByOthers,
    OnlyOtherLabels,
    Waiting,
    NothingFits,
    UnderTheirLevel,
    StopsClaiming,
    FinishesWaits,
    RunMoves,
    ClaimsHeld,
    WaitsOutAnOutage,
    TakeWaitsOutGithub,
    TakeFailed,
    TakeUnanswered,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Reason {
    kind: Kind,
    cap: Option<QueueCap>,
    only_the_owner_ends_it: bool,
    told: Option<String>,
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
            Idles::ApprovedByOthers { .. } => (Kind::ApprovedByOthers, None),
            Idles::OnlyOtherLabels { .. } => (Kind::OnlyOtherLabels, None),
            Idles::Waiting(wait) => (Kind::Waiting, Some(wait)),
            Idles::NothingFits(wait) => (Kind::NothingFits, Some(wait)),
            Idles::UnderTheirLevel(wait) => (Kind::UnderTheirLevel, Some(wait)),
            Idles::StopsClaiming { .. } => (Kind::StopsClaiming, None),
            Idles::FinishesWaits => (Kind::FinishesWaits, None),
            Idles::RunMoves(wait) => (Kind::RunMoves, Some(wait)),
            Idles::ClaimsHeld(_) => (Kind::ClaimsHeld, None),
            Idles::WaitsOutAnOutage { .. } => (Kind::WaitsOutAnOutage, None),
            Idles::TakeWaitsOutGithub { .. } => (Kind::TakeWaitsOutGithub, None),
            Idles::TakeFailed { .. } => (Kind::TakeFailed, None),
            Idles::TakeUnanswered { .. } => (Kind::TakeUnanswered, None),
        };
        Reason {
            kind,
            cap: match wait {
                Some(Wait::QueueFull { cap, .. } | Wait::QueueFullOnTheOwner { cap, .. }) => {
                    Some(*cap)
                }
                _ => None,
            },
            only_the_owner_ends_it: !wait.is_some_and(Wait::waits_on_others)
                && matches!(
                    wait,
                    Some(
                        Wait::QueueFullOnTheOwner { .. }
                            | Wait::Blocked { in_flight: 0, .. }
                            | Wait::Waiting { moving: 0, .. }
                    )
                ),
            told: match self {
                Idles::StopsClaiming { why, .. } => Some(why.to_owned()),
                Idles::RunMoves(wait) => Some(wait.to_string()),
                Idles::ClaimsHeld(holds) => {
                    Some(format!("{} until {}", holds.why(), holds.until()))
                }
                Idles::TakeFailed { error, .. } => Some(error.to_owned()),
                _ => None,
            },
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
            Idles::ApprovedByOthers { count } => tracing::info!(
                name: "lane.approved_by_others",
                holder,
                idle_ms,
                count,
                "lane.approved_by_others"
            ),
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
            Idles::UnderTheirLevel(wait) => {
                tracing::info!(name: "lane.under_their_level", holder, idle_ms, waits = %wait, "lane.under_their_level");
            }
            Idles::StopsClaiming { run, why } => tracing::info!(
                name: "lane.stops_claiming",
                holder,
                idle_ms,
                run = run.0,
                why,
                "lane.stops_claiming"
            ),
            Idles::FinishesWaits => tracing::info!(
                name: "lane.finishes_waits",
                holder,
                idle_ms,
                "lane.finishes_waits: the stop time passed, so it claims nothing and only resumes units whose wait ends within the grace period"
            ),
            Idles::RunMoves(wait) => {
                tracing::info!(name: "lane.run_moves", holder, idle_ms, waits = %wait, "lane.run_moves");
            }
            Idles::ClaimsHeld(holds) => tracing::info!(
                name: "lane.claims_held",
                holder,
                idle_ms,
                why = holds.why(),
                until = holds.until(),
                "lane.claims_held"
            ),
            Idles::WaitsOutAnOutage { until, why } => tracing::info!(
                name: "lane.waits_out_an_outage",
                holder,
                idle_ms,
                until = %until,
                why,
                "lane.waits_out_an_outage"
            ),
            Idles::TakeWaitsOutGithub { kind, until, why } => tracing::info!(
                name: "lane.take_waits_out_github",
                holder,
                idle_ms,
                kind,
                until = %until,
                why,
                "lane.take_waits_out_github"
            ),
            Idles::TakeFailed { kind, error } | Idles::TakeUnanswered { kind, error } => {
                tracing::warn!(name: "lane.take_failed", holder, idle_ms, kind, error, "lane.take_failed");
            }
        }
    }
}

#[derive(Debug)]
struct Beat<T> {
    said: Option<(T, Timestamp)>,
}

impl<T> Default for Beat<T> {
    fn default() -> Beat<T> {
        Beat { said: None }
    }
}

impl<T: PartialEq> Beat<T> {
    fn is_due(&mut self, what: T, now: Timestamp) -> bool {
        let said_lately = self
            .said
            .as_ref()
            .is_some_and(|(said, at)| *said == what && now.duration_since(*at) < IDLE_LOG_EVERY);
        if !said_lately {
            self.said = Some((what, now));
        }
        !said_lately
    }
}

#[derive(Debug, Default)]
pub(crate) struct IdleLog {
    state: State,
    began: Option<Timestamp>,
    reason: Beat<Reason>,
    ready_elsewhere: Beat<(LabelFilter, u32)>,
    passed_over_for_level: Beat<Vec<String>>,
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
        let retries_in_an_outage = reason.kind == Kind::TakeUnanswered
            && matches!(&self.reason.said, Some((said, _)) if said.kind == Kind::WaitsOutAnOutage);
        !retries_in_an_outage && self.reason.is_due(reason, now)
    }
}

pub(crate) fn idles(setup: &mut Setup<'_>, why: Idles<'_>) {
    crate::restart::says_it_looked(setup);
    let now = setup.clock.now();
    let log = &mut setup.watched.idle;
    log.took_nothing(now);
    if log.is_due(why.reason(), now) {
        let idle_ms = log.idle_ms(now);
        why.log(setup, idle_ms);
    }
}

pub(crate) fn idles_through_a_recorded_pause(setup: &mut Setup<'_>) {
    crate::restart::says_it_looked(setup);
    let now = setup.clock.now();
    setup.watched.idle.took_nothing(now);
    setup.watched.idle.reason = Beat::default();
}

pub(crate) fn ready_under_other_labels(setup: &mut Setup<'_>, ready: u32) {
    let now = setup.clock.now();
    let labels = &setup.settings.labels;
    if setup
        .watched
        .idle
        .ready_elsewhere
        .is_due((labels.clone(), ready), now)
    {
        tracing::info!(
            name: "lane.ready_under_other_labels",
            holder = setup.settings.holder,
            labels = %labels,
            ready,
            "lane.ready_under_other_labels"
        );
    }
}

pub(crate) fn by_name(passed_over: Vec<PassedOverForLevel>) -> BTreeMap<String, String> {
    passed_over
        .into_iter()
        .map(|passed| (format!("unit {}", passed.unit), passed.why))
        .collect()
}

pub(crate) fn passed_over_for_level(setup: &mut Setup<'_>, passed_over: &BTreeMap<String, String>) {
    let now = setup.clock.now();
    let every: Vec<String> = passed_over.keys().cloned().collect();
    let beat = &mut setup.watched.idle.passed_over_for_level;
    if every.is_empty() {
        *beat = Beat::default();
        return;
    }
    if !beat.is_due(every, now) {
        return;
    }
    let mut by_why: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (name, why) in passed_over {
        by_why.entry(why).or_default().push(name);
    }
    for (why, names) in by_why {
        tracing::info!(
            name: "lane.passed_over_for_level",
            holder = setup.settings.holder,
            passed_over = names.join(", "),
            why,
            "lane.passed_over_for_level"
        );
    }
}

pub(crate) fn none_ready_under_other_labels(setup: &mut Setup<'_>) {
    setup.watched.idle.ready_elsewhere = Beat::default();
}

pub(crate) fn took(setup: &mut Setup<'_>, claim: &Claim) {
    let now = setup.clock.now();
    let Some(to) = setup.watched.idle.state.on(Event::TookAUnit) else {
        return;
    };
    let idle_ms = setup.watched.idle.idle_ms(now);
    let log = &mut setup.watched.idle;
    log.state = to;
    log.began = None;
    log.reason = Beat::default();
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
