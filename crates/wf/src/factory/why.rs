use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;
use lane::{IssueQueue, IssueRef, LaneKind, Settings, Setup};
use machines::unit::State;
use os::Os;
use store::Store;
use tracker::{LabelFilter, Needed, On, QueueCap, QueuePlace, Run, Runs, Tracker, Unit, UnitId};

use super::{Factory, SystemClock};
use crate::commands::open_store_to_show;
use crate::issue_needs::{KeptHold, kept_holds};
use crate::output::Output;
use crate::status::{InLine, Listed, NotRead, OUTSIDE_LIMIT, QueueSeen};
use crate::unit_name::{Repositories, UnitName, UnitOrIssue};
use crate::why::{Held, Lasts, ListingRead, Reason, Why, minute};

const ASKS_FOR_NO_LANE: &str = "why";

pub(super) struct Asking<'a> {
    pub(super) os: &'a dyn Os,
    pub(super) clock: &'a dyn lane::Clock,
    pub(super) state_dir: &'a Path,
    pub(super) root: Option<&'a Path>,
    pub(super) usage_file: Option<PathBuf>,
    pub(super) seen: &'a QueueSeen,
    pub(super) not_read: &'a [NotRead],
}

struct Seat {
    number: Option<u32>,
    kind: LaneKind,
    labels: LabelFilter,
}

struct Thing {
    unit: Option<Unit>,
    issue: Option<IssueRef>,
    place: QueuePlace,
    asked: String,
    work_continues: Option<String>,
}

struct Taking {
    seats: Vec<Seat>,
    labels: Vec<String>,
    kind: String,
    only_from_listings: bool,
    listed: Vec<Listed>,
    label: Option<&'static str>,
}

impl Seat {
    fn takes_labels(&self, labels: &[String]) -> bool {
        self.labels.takes(labels)
    }
}

impl Thing {
    fn key(&self) -> Option<String> {
        self.unit
            .as_ref()
            .and_then(|unit| unit.key.clone())
            .or_else(|| self.issue.as_ref().map(IssueRef::key))
    }

    fn is_taken_by(&self, kind: &LaneKind, root: Option<&Path>) -> bool {
        if let Some(queue) = kind.issue_queue() {
            return self.issue.as_ref().is_some_and(|at| {
                root.and_then(|root| (queue.repository)(root).ok())
                    .is_none_or(|repo| repo == at.repo)
            });
        }
        if !kind.work_is_listed() {
            return true;
        }
        self.unit.as_ref().is_some_and(|unit| {
            kind.unit_kinds()
                .is_none_or(|kinds| kinds.contains(&unit.kind))
        })
    }
}

fn joined(labels: &[String]) -> String {
    match labels {
        [] => String::from("no label"),
        labels => labels.join(", "),
    }
}

fn last_note(tracker: &Tracker<'_>, id: UnitId) -> anyhow::Result<String> {
    let (_, moves) = tracker.show(id)?;
    let note = moves
        .last()
        .map(|last| last.note.as_str())
        .unwrap_or_default();
    Ok(match note.lines().next() {
        Some(line) if !line.trim().is_empty() => format!(": {}", line.trim()),
        _ => String::new(),
    })
}

fn over_or_in_hand(tracker: &Tracker<'_>, unit: &Unit) -> anyhow::Result<Option<Held>> {
    let id = unit.id;
    let held = match unit.state {
        State::Queued | State::Waiting | State::Stuck | State::Parked => return Ok(None),
        State::Done => Held::new(
            Reason::Done,
            Lasts::UntilSomeoneActs,
            format!("unit {id} is done{}", last_note(tracker, id)?),
            "someone adds the work that is left as a new unit",
        ),
        State::Dropped => Held::new(
            Reason::Dropped,
            Lasts::UntilSomeoneActs,
            format!("unit {id} is dropped{}", last_note(tracker, id)?),
            "someone adds it again as a new unit",
        ),
        State::Claimed | State::Parking | State::Dropping | State::Requeueing => Held::new(
            Reason::Taken,
            Lasts::WhileOthersWork,
            format!(
                "{} works on unit {id}, attempt {}",
                unit.holder.as_deref().unwrap_or("a lane"),
                unit.attempt
            ),
            "the attempt ends",
        ),
        State::ReadyToLand | State::Landing | State::Recalling => Held::new(
            Reason::Taken,
            Lasts::WhileOthersWork,
            format!("unit {id} was worked and is now with the lander"),
            "it lands, or the lander hands it back",
        ),
    };
    Ok(Some(held))
}

fn waits_of(tracker: &Tracker<'_>, unit: &Unit, now: Timestamp) -> anyhow::Result<Vec<Held>> {
    let Some(waiting) = tracker.wait_of(unit.id, now)?.filter(|wait| !wait.over) else {
        return Ok(Vec::new());
    };
    let left = waiting.things.iter().filter(|thing| !thing.stands.ended());
    Ok(left
        .map(|thing| {
            let lasts = match (&thing.on, waiting.give_up_at) {
                (On::Time(at), gives_up) => Lasts::Until(gives_up.map_or(*at, |end| end.min(*at))),
                (_, Some(gives_up)) => Lasts::Until(gives_up),
                (on, None)
                    if thing.stands.stalled()
                        || on.waits_on_the_operator()
                        || thing.waits_on_the_operator() =>
                {
                    Lasts::UntilSomeoneActs
                }
                _ => Lasts::WhileOthersWork,
            };
            let ends_when = match waiting.give_up_at {
                Some(at) => format!("{} ends, or the wait gives up at {}", thing.on, minute(at)),
                None => format!("{} ends", thing.on),
            };
            Held::new(
                Reason::Waiting,
                lasts,
                format!(
                    "attempt {} waits: {}",
                    waiting.attempt,
                    thing.for_the_operator()
                ),
                ends_when,
            )
        })
        .collect())
}

fn unmet(needed: &Needed) -> Held {
    let (lasts, ends_when) = match needed {
        Needed::Unit { id, state, .. } => match state {
            State::Stuck => (
                Lasts::UntilSomeoneActs,
                format!("unit {id} is done, which first needs `tracker requeue {id}`"),
            ),
            State::Parked => (
                Lasts::UntilSomeoneActs,
                format!("unit {id} is done, which first needs `tracker unpark {id}`"),
            ),
            State::Dropped => (
                Lasts::UntilSomeoneActs,
                format!("`tracker unneed` takes the need away, since unit {id} is dropped"),
            ),
            _ => (Lasts::WhileOthersWork, format!("unit {id} is done")),
        },
        Needed::Question { .. } => (
            Lasts::UntilSomeoneActs,
            format!("{} is answered or withdrawn", needed.on()),
        ),
        Needed::Probe { .. } => (
            if needed.on().waits_on_the_operator() {
                Lasts::UntilSomeoneActs
            } else {
                Lasts::WhileOthersWork
            },
            format!("{} is met", needed.on()),
        ),
        Needed::Time { at, .. } => (Lasts::Until(*at), format!("it is {}", minute(*at))),
    };
    Held::new(
        Reason::Prerequisite,
        lasts,
        format!("it needs {needed}"),
        ends_when,
    )
}

fn unit_is_held(tracker: &Tracker<'_>, unit: &Unit, now: Timestamp) -> anyhow::Result<Vec<Held>> {
    let id = unit.id;
    let mut held = Vec::new();
    match unit.state {
        State::Stuck => held.push(Held::new(
            Reason::Stuck,
            Lasts::UntilSomeoneActs,
            format!("unit {id} is stuck{}", last_note(tracker, id)?),
            format!("`tracker requeue {id}` puts it back in the queue"),
        )),
        State::Parked => held.push(Held::new(
            Reason::Parked,
            Lasts::UntilSomeoneActs,
            format!("unit {id} is set aside{}", last_note(tracker, id)?),
            format!("`tracker unpark {id}` puts it back in the queue"),
        )),
        _ => {}
    }
    let needs = tracker.needs(id, now)?;
    held.extend(
        needs
            .iter()
            .filter(|need| !need.met)
            .map(|need| unmet(&need.on)),
    );
    if let Some(url) = tracker.draft_being_closed(id)? {
        held.push(Held::new(
            Reason::ClosingDraft,
            Lasts::WhileOthersWork,
            format!("wf still closes the draft pull request of its earlier attempt, {url}"),
            "GitHub has closed that draft; lanes try again by themselves",
        ));
    }
    if let Some(left) = tracker.left_running()?.iter().find(|left| left.unit == id) {
        held.push(Held::new(
            Reason::LeftRunning,
            Lasts::WhileOthersWork,
            left.to_string(),
            format!(
                "job {} ends, at its limit at the latest; `job stop {}` ends it now",
                left.job, left.job
            ),
        ));
    }
    if let Some(session) = tracker.kept_for_the_session_that_asked(id)? {
        held.push(Held::new(
            Reason::KeptForItsSession,
            Lasts::UntilSomeoneActs,
            format!("a person asked for it in the session {session}, and that approved it for that session alone"),
            "that session takes it again, or it is approved for lanes in the tracker it was filed in",
        ));
    }
    if held.is_empty() && unit.state == State::Queued && !tracker.claimable(now)?.contains(&id) {
        anyhow::bail!(
            "no lane may claim unit {id} now, and why knows no reason for it: if it says so again, report it as a defect of wf"
        );
    }
    Ok(held)
}

fn not_in_its_listing(
    at: &IssueRef,
    thing: &Thing,
    queue: &IssueQueue,
    listed: Option<&Listed>,
) -> Option<Held> {
    let unit = thing.unit.as_ref();
    let label = queue.label;
    let approve = format!(
        "`gh issue edit {} --repo {} --add-label {}`",
        at.number,
        at.repo,
        lane::shell_join(&[label.to_owned()])
    );
    let Some(listed) = listed else {
        return unit.is_none().then(|| {
            Held::new(
                Reason::ListingNotRead,
                Lasts::WhileOthersWork,
                format!("GitHub's open issues labelled {label} in {} could not be read, so it is not known whether it is one of them", at.repo),
                "GitHub answers",
            )
        });
    };
    let listing = &listed.listing;
    if let Some(issue) = listing
        .issues
        .iter()
        .find(|issue| issue.number == at.number)
    {
        if queue.admits(issue) {
            return listed.passed_over(at.number).then(|| {
                Held::new(
                    Reason::ApprovedByOthers,
                    Lasts::UntilSomeoneActs,
                    "this run's issue lanes take only issues you approved or that are assigned to you",
                    "the issue is assigned to you, you approve it or you run `up --mine=false`",
                )
            });
        }
        return Some(if issue.is_open() {
            Held::new(
                Reason::Unlabelled,
                Lasts::UntilSomeoneActs,
                format!("it is open and does not have the label {label}"),
                format!("{approve} gives it the label"),
            )
        } else {
            Held::new(
                Reason::Closed,
                Lasts::UntilSomeoneActs,
                "it is closed on GitHub",
                format!("someone reopens it with the label {label}"),
            )
        });
    }
    if unit.is_some_and(|unit| unit.created_at >= listing.at) {
        return None;
    }
    if !listing.complete {
        if listed.approved_by_others.is_some() {
            return Some(Held::new(
                Reason::ListingNotRead,
                Lasts::WhileOthersWork,
                format!(
                    "wf could not check whether this issue is among the open issues labelled {label} in {} that --mine allows",
                    at.repo
                ),
                "GitHub answers with the issue's approval and assignees",
            ));
        }
        if lane::is_read_past_the_listing(thing.place) {
            return None;
        }
        return Some(Held::new(
            Reason::PastTheListing,
            Lasts::WhileOthersWork,
            format!(
                "lanes read the oldest {} open issues labelled {label}, and it is not among them",
                listing.issues.len()
            ),
            "older issues close, or `tracker prioritize` gives it a priority above 0; if it is closed or has no label, only opening it with the label does",
        ));
    }
    Some(Held::new(
        Reason::NotListed,
        Lasts::UntilSomeoneActs,
        format!(
            "GitHub did not list it at {} among the open issues labelled {label}, so it is closed, does not have the label, or does not exist",
            minute(listing.at)
        ),
        format!("it is open with the label, which {approve} gives it, and GitHub is listed again"),
    ))
}

fn parked_here(tracker: &Tracker<'_>, key: &str, now: Timestamp) -> anyhow::Result<Option<Held>> {
    let mut all = tracker.parked_issues(now)?.into_iter();
    Ok(all.find(|parked| parked.key == key).map(|parked| {
        Held::new(
            Reason::Parked,
            parked.until.map_or(Lasts::UntilSomeoneActs, Lasts::Until),
            format!("it is {}", crate::status::said_of_parked(&parked)),
            match parked.until {
                Some(until) => format!(
                    "it is {}, or `tracker unpark {key}` before that",
                    minute(until)
                ),
                None => format!("`tracker unpark {key}` gives it back to the lanes"),
            },
        )
    }))
}

fn held_by_the_factorys_look(state_dir: &Path, key: &str) -> anyhow::Result<Vec<Held>> {
    let exempt = "the factory lets it go; `tracker exempt` can pass a hold the factory lets an exemption pass";
    Ok(kept_holds(state_dir, key)?
        .into_iter()
        .map(|hold| match hold {
            KeptHold::Issue(blocker) => Held::new(
                Reason::Prerequisite,
                if blocker.ends_with("(open)") {
                    Lasts::WhileOthersWork
                } else {
                    Lasts::UntilSomeoneActs
                },
                format!("it is blocked by {blocker}"),
                "that issue is closed as completed, or the dependency is removed on GitHub",
            ),
            KeptHold::OthersWords => Held::new(
                Reason::OthersWords,
                Lasts::UntilSomeoneActs,
                lane::NOT_THE_FACTORYS_WORDS,
                "an issue of your own has its text and the label",
            ),
            KeptHold::LabelNotCounted(why) if why == lane::EDITED_AFTER_APPROVAL => Held::new(
                Reason::LabelNotCounted,
                Lasts::UntilSomeoneActs,
                format!("it was {why}"),
                "an account that may approve work applies the label again after reading the changes",
            ),
            KeptHold::LabelNotCounted(why) => Held::new(
                Reason::LabelNotCounted,
                Lasts::UntilSomeoneActs,
                format!("it waits on {why}"),
                "an account that may approve work removes the label and applies it again, or `Gh::labels_from` names the app that applied it",
            ),
            KeptHold::Factorys { why, since } => Held::new(
                Reason::FactoryHold,
                Lasts::WhileOthersWork,
                match since {
                    Some(since) => {
                        format!("the factory holds it back since {}: {why}", minute(since))
                    }
                    None => format!("the factory holds it back: {why}"),
                },
                exempt,
            ),
        })
        .collect())
}

fn held_elsewhere(seen: &QueueSeen, key: &str, continuing: bool) -> Option<Held> {
    if !continuing && let Some(assignment) = seen.assigned_elsewhere.get(key) {
        return Some(Held::new(
            Reason::HeldElsewhere,
            Lasts::WhileOthersWork,
            assignment.why.clone()?,
            "you assign yourself or remove the other assignees on GitHub",
        ));
    }
    let held = seen.held.iter().find(|held| held.key == key)?;
    let (why, ends_when) = match (held.pull_request, &held.permission_unknown) {
        (Some(number), Some(why)) => (
            format!(
                "pull request #{number} holds it because its author's permission to write is unknown. {why}"
            ),
            format!(
                "GitHub shows that the author cannot push, or pull request #{number} is merged or closed"
            ),
        ),
        (Some(number), None) => (
            format!(
                "pull request #{number}{} would close it",
                held.head
                    .as_ref()
                    .map_or_else(String::new, |head| format!(" from {head}"))
            ),
            format!("pull request #{number} is merged or closed"),
        ),
        (None, _) => (
            held.why
                .clone()
                .unwrap_or_else(|| String::from("its branch is held")),
            String::from("whoever holds its branch lands the work or lets the branch go"),
        ),
    };
    Some(Held::new(
        Reason::HeldElsewhere,
        Lasts::WhileOthersWork,
        format!("{why} (seen by {} at {})", held.by, minute(held.at)),
        ends_when,
    ))
}

fn no_seat_takes(taking: &Taking, run: Option<&Run>, now: Timestamp) -> Option<Held> {
    if taking.seats.is_empty() {
        return Some(Held::new(
            Reason::NoLane,
            Lasts::UntilSomeoneActs,
            format!("no lane takes work of kind {}", taking.kind),
            "`up --kind` starts a lane of a kind that does",
        ));
    }
    let fit: Vec<&Seat> = taking
        .seats
        .iter()
        .filter(|seat| seat.takes_labels(&taking.labels))
        .collect();
    if fit.is_empty() {
        let mut filters: Vec<String> = taking
            .seats
            .iter()
            .map(|seat| seat.labels.to_string())
            .collect();
        filters.dedup();
        return Some(Held::new(
            Reason::OtherLabels,
            Lasts::UntilSomeoneActs,
            format!(
                "it has {}, and the lanes take {}",
                joined(&taking.labels),
                filters.join(" or ")
            ),
            "`up --only` names a label it has, or `tracker label` gives its unit one the lanes take",
        ));
    }
    let run = run?;
    let stops: Vec<_> = fit
        .iter()
        .filter_map(|seat| run.stops_claiming(seat.number?, now))
        .collect();
    if let Some(why) = stops.first().filter(|_| stops.len() == fit.len()) {
        return Some(Held::new(
            Reason::StopTime,
            Lasts::UntilSomeoneActs,
            format!("no lane claims: {why}"),
            "`up` gives the run a later stop time or starts a new one",
        ));
    }
    let lanes: Vec<u32> = fit.iter().filter_map(|seat| seat.number).collect();
    all_are_down(run, &lanes, now)
}

fn all_are_down(run: &Run, lanes: &[u32], now: Timestamp) -> Option<Held> {
    let down: Vec<_> = lanes
        .iter()
        .filter_map(|lane| run.left_down.get(lane))
        .collect();
    let first = down.first().filter(|_| down.len() == lanes.len())?;
    let retry = lanes
        .iter()
        .filter_map(|lane| run.next_try(*lane, now))
        .min();
    Some(Held::new(
        Reason::LanesDown,
        retry.map_or(Lasts::UntilSomeoneActs, Lasts::Until),
        format!("every lane that takes it is down: {}", first.why),
        match retry {
            Some(at) => format!("a lane starts again, tried next at {}", minute(at)),
            None => String::from("`up` starts the lanes again"),
        },
    ))
}

fn claims_are_held(
    setup: &mut Setup<'_>,
    unit: Option<&Unit>,
    run: Option<&Run>,
    now: Timestamp,
) -> anyhow::Result<Vec<Held>> {
    let holds = lane::claim_holds(&setup.state_dir, run, now, &setup.clock.zone());
    let claimable = Tracker::new(setup.store).claimable(now)?;
    let mut lets_through = |hold: &lane::ClaimHolds| -> anyhow::Result<bool> {
        let Some(unit) = unit else {
            return Ok(false);
        };
        if !claimable.contains(&unit.id) {
            return Ok(unit.attempt > 0 && hold.by_up.is_none());
        }
        Ok(lane::claimable_through(setup.store, hold, now)?.contains(&unit.id))
    };
    let mut held = Vec::new();
    if let Some(by_hand) = holds.by_hand {
        let why = match by_hand.why.trim() {
            "" => String::new(),
            why => format!(": {why}"),
        };
        let new = Held::new(
            Reason::HeldByHand,
            by_hand.until.map_or(Lasts::UntilSomeoneActs, Lasts::Until),
            format!(
                "{} holds new claims{why}",
                tracker::actor_in_words(&by_hand.by)
            ),
            match by_hand.until {
                Some(until) => format!("it is {}, or `go-on` before that", minute(until)),
                None => String::from("`go-on` ends the hold"),
            },
        );
        let alone = lane::ClaimHolds {
            by_hand: Some(by_hand),
            ..lane::ClaimHolds::default()
        };
        held.extend((!lets_through(&alone)?).then_some(new));
    }
    if let Some(by_up) = holds.by_up {
        let new = Held::new(
            Reason::HeldByUp,
            Lasts::Until(by_up.until),
            format!("an `up` holds new claims: {}", by_up.why),
            format!(
                "that `up` has moved the run or given up, at {} at the latest",
                minute(by_up.until)
            ),
        );
        let alone = lane::ClaimHolds {
            by_up: Some(by_up),
            ..lane::ClaimHolds::default()
        };
        held.extend((!lets_through(&alone)?).then_some(new));
    }
    if let Some(by_hours) = holds.by_hours {
        let alone = lane::ClaimHolds {
            by_hours: Some(by_hours),
            ..lane::ClaimHolds::default()
        };
        held.extend((!lets_through(&alone)?).then(|| {
            Held::new(
                Reason::OutsideHours,
                Lasts::Until(by_hours.until),
                format!("lanes claim only within the hours {}", by_hours.hours),
                format!(
                    "it is {}, or `up --hours none` drops the hours",
                    minute(by_hours.until)
                ),
            )
        }));
    }
    if holds.by_finish.is_some() {
        let alone = lane::ClaimHolds {
            by_finish: holds.by_finish,
            ..lane::ClaimHolds::default()
        };
        held.extend((!lets_through(&alone)?).then(|| {
            Held::new(
                Reason::Finishing,
                Lasts::UntilSomeoneActs,
                "the run claims nothing new and ends once what is in flight has landed",
                "`up` lets the run go on, or starts the next one",
            )
        }));
    }
    Ok(held)
}

fn run_moves(run: &Run) -> Option<Held> {
    let moving = run.moving.as_ref()?;
    Some(Held::new(
        Reason::RunMoves,
        Lasts::WhileOthersWork,
        format!(
            "the run moves to wf build {} since {}",
            moving.to,
            minute(moving.since)
        ),
        "a lane that takes it runs that build",
    ))
}

fn no_run() -> Held {
    Held::new(
        Reason::NoRun,
        Lasts::UntilSomeoneActs,
        "no run is open, so wf keeps no lane",
        "`up` starts a run",
    )
}

impl Factory {
    pub(super) fn answers_why(
        &self,
        which: &UnitName,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let Some(lines) = which.as_lines() else {
            return self.answers_why_of_a_unit(which, state_dir, clock, out);
        };
        if !lines.file.is_file() {
            return self
                .answers_why_of_a_unit(which, state_dir, clock, out)
                .with_context(|| {
                    format!(
                        "there is no file {} here, so {which} was taken for the key of a unit",
                        lines.file.display()
                    )
                });
        }
        let tells = self.tells_of_lines.context(
            "this factory cannot tell who wrote a line: call recaps::register, of wf's crate recaps, on it, or Factory::why_tells_of_lines with a function of your own",
        )?;
        tells(&lines, &self.hand(state_dir, clock, out))?;
        Ok(ExitCode::SUCCESS)
    }

    fn answers_why_of_a_unit(
        &self,
        which: &UnitName,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let now = clock();
        let mut store = open_store_to_show(state_dir, now)?;
        let mine = Runs::new(&mut store)
            .open_run()?
            .is_some_and(|run| run.mine);
        let mut look = self.looks_outside(os::call_began(), OUTSIDE_LIMIT, mine);
        let root = look.checkout().map(Path::to_owned);
        let (seen, not_read) = self.queue_seen(look, state_dir, now);
        let asking = Asking {
            os: &*jobs::job_runner()?,
            clock: &SystemClock,
            state_dir,
            root: root.as_deref(),
            usage_file: lane::usage_file(),
            seen: &seen,
            not_read: &not_read,
        };
        out.show(&self.why(&mut store, which, &asking)?)?;
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn why(
        &self,
        store: &mut Store,
        which: &UnitName,
        asking: &Asking<'_>,
    ) -> anyhow::Result<Why> {
        let now = asking.clock.now();
        let run = Runs::new(store).open_run()?;
        let thing = self.thing_named(store, which, asking)?;
        let taking = self.taking(&thing, run.as_ref(), asking)?;
        let title = thing
            .unit
            .as_ref()
            .map(|unit| unit.title.clone())
            .or_else(|| {
                let number = thing.issue.as_ref()?.number;
                let mut issues = taking.listed.iter().flat_map(|of| &of.listing.issues);
                issues
                    .find(|issue| issue.number == number)
                    .map(|issue| issue.title.clone())
            });
        let mut shown = Why {
            asked: thing.asked.clone(),
            title,
            unit: thing.unit.as_ref().map(|unit| unit.id),
            state: thing.unit.as_ref().map(|unit| unit.state.to_string()),
            held_by: Vec::new(),
            ahead: None,
            listed: taking
                .listed
                .iter()
                .map(|of| ListingRead {
                    repo: of.repo.clone(),
                    label: of.label.clone(),
                    at: of.listing.at,
                    age_seconds: now.duration_since(of.listing.at).as_secs().max(0),
                    complete: of.listing.complete,
                })
                .collect(),
            notes: thing.work_continues.iter().cloned().collect(),
        };
        if let Some(unit) = &thing.unit
            && let Some(held) = over_or_in_hand(&Tracker::new(store), unit)?
        {
            shown.held_by.push(held);
            return Ok(shown);
        }
        shown
            .notes
            .extend(notes(&thing, &taking, run.as_ref(), asking));
        let waiting = thing
            .unit
            .as_ref()
            .filter(|unit| unit.state == State::Waiting);
        if let Some(unit) = waiting {
            shown.held_by = waits_of(&Tracker::new(store), unit, now)?;
            shown.held_by.extend(resumes_not(unit, run.as_ref(), now));
            if shown.held_by.is_empty() {
                shown.ahead = Some(resumed_before(store, unit, run.as_ref(), now)?);
            }
        } else {
            shown.notes.extend(read_past_the_listing(&thing, &taking));
            shown.held_by = self.held_from_a_claim(store, &thing, &taking, run.as_ref(), asking)?;
            if shown.held_by.is_empty() {
                shown.ahead = ahead(store, &thing, &taking, asking)?;
            }
        }
        let work_takes = lane::expected_length_under(&self.expects, store, &taking.kind)?;
        Held::longest_first(&mut shown.held_by, work_takes, now);
        Ok(shown)
    }

    fn thing_named(
        &self,
        store: &mut Store,
        which: &UnitName,
        asking: &Asking<'_>,
    ) -> anyhow::Result<Thing> {
        let tracker = Tracker::new(store);
        let repositories = Repositories {
            issue_queues: &self.issue_queues(),
            root: asking.root,
        };
        let (unit, key) = match which.unit_or_issue(&tracker, repositories)? {
            UnitOrIssue::Unit(id) => {
                let (unit, _) = tracker.show(id)?;
                let key = unit.key.clone();
                (Some(unit), key)
            }
            UnitOrIssue::Issue(key) => (None, Some(key)),
        };
        let issue = key.as_deref().and_then(lane::issue_of_key);
        let asked = match (&issue, &unit) {
            (Some(at), _) => format!("{}#{}", at.repo, at.number),
            (None, _) => which.to_string(),
        };
        let place = match (&unit, &issue) {
            (Some(unit), _) => unit.queue_place(),
            (None, Some(at)) => lane::places_in_line(store, &at.repo)?
                .get(&at.number)
                .copied()
                .unwrap_or_default(),
            (None, None) => QueuePlace::default(),
        };
        let work_continues = match &unit {
            Some(unit) => asking.seen.work_continues(store, unit)?,
            None => None,
        };
        Ok(Thing {
            work_continues,
            unit,
            issue,
            place,
            asked,
        })
    }

    fn taking(
        &self,
        thing: &Thing,
        run: Option<&Run>,
        asking: &Asking<'_>,
    ) -> anyhow::Result<Taking> {
        let mut seats = match run {
            Some(run) => run
                .wanted_lanes()
                .map(|lane| {
                    Ok(Seat {
                        number: Some(lane),
                        kind: self.kind_named(run.kind_of(lane))?,
                        labels: run.labels_of(lane),
                    })
                })
                .collect::<anyhow::Result<Vec<_>>>()?,
            None => self
                .lane_kinds()
                .into_iter()
                .map(|kind| Seat {
                    number: None,
                    kind,
                    labels: LabelFilter::default(),
                })
                .collect(),
        };
        seats.retain(|seat| thing.is_taken_by(&seat.kind, asking.root));
        let queues: Vec<IssueQueue> = seats
            .iter()
            .filter_map(|seat| seat.kind.issue_queue())
            .collect();
        let only_from_listings = !queues.is_empty() && queues.len() == seats.len();
        let listed_of = |queue: &IssueQueue| {
            let at = thing.issue.as_ref()?;
            let mut all = asking.seen.listed.iter();
            all.find(|listed| listed.repo == at.repo && listed.is_of(queue))
        };
        let mut listed: Vec<Listed> = Vec::new();
        for of in queues.iter().filter_map(listed_of) {
            if !listed
                .iter()
                .any(|known| known.label == of.label && known.kind == of.kind)
            {
                listed.push(of.clone());
            }
        }
        let admits = |queue: &&IssueQueue| {
            thing
                .issue
                .as_ref()
                .is_some_and(|at| not_in_its_listing(at, thing, queue, listed_of(queue)).is_none())
        };
        let queue = queues.iter().find(admits).or(queues.first());
        let kind = match (&thing.unit, queue) {
            (Some(unit), _) => unit.kind.clone(),
            (None, Some(queue)) => queue.kind.to_owned(),
            (None, None) => String::from("issue"),
        };
        Ok(Taking {
            labels: match (&thing.unit, queue) {
                (Some(unit), _) => unit.labels.clone(),
                (None, queue) => queue.iter().map(|queue| queue.label.to_owned()).collect(),
            },
            label: queue.map(|queue| queue.label),
            kind,
            only_from_listings,
            listed,
            seats,
        })
    }

    pub(super) fn setup_to_ask<'a>(
        &'a self,
        store: &'a mut Store,
        asking: &Asking<'a>,
        holder: &str,
    ) -> Setup<'a> {
        let root = asking.root.unwrap_or(asking.state_dir);
        Setup {
            store,
            os: asking.os,
            clock: asking.clock,
            worker: &**self.worker,
            named_workers: self.named_workers.clone(),
            repo: self.repo(root.to_path_buf()),
            state_dir: asking.state_dir.to_path_buf(),
            settings: Settings {
                usage_file: asking.usage_file.clone(),
                ..self.settings(holder, Vec::new())
            },
            passed_env: self.passed_env(),
            prepare: self.prepare,
            watched: lane::Watched::default(),
            between_polls: None,
            kind: None,
            taken_by: None,
            scopes: self.scoped.clone(),
        }
    }

    fn held_from_a_claim(
        &self,
        store: &mut Store,
        thing: &Thing,
        taking: &Taking,
        run: Option<&Run>,
        asking: &Asking<'_>,
    ) -> anyhow::Result<Vec<Held>> {
        let now = asking.clock.now();
        let unit = thing.unit.as_ref();
        let mut held = match unit {
            Some(unit) => unit_is_held(&Tracker::new(store), unit, now)?,
            None => Vec::new(),
        };
        if let Some(at) = &thing.issue
            && taking.only_from_listings
        {
            let mut not_listed = Vec::new();
            let mut admitted = false;
            for queue in taking
                .seats
                .iter()
                .filter_map(|seat| seat.kind.issue_queue())
            {
                let listed = taking.listed.iter().find(|listed| listed.is_of(&queue));
                match not_in_its_listing(at, thing, &queue, listed) {
                    None => admitted = true,
                    Some(held) if not_listed.contains(&held) => {}
                    Some(held) => not_listed.push(held),
                }
            }
            if !admitted {
                held.extend(not_listed);
            }
            held.extend(held_by_the_factorys_look(asking.state_dir, &at.key())?);
        }
        if let Some(key) = thing.key() {
            if unit.is_none() {
                held.extend(parked_here(&Tracker::new(store), &key, now)?);
            }
            held.extend(held_elsewhere(
                asking.seen,
                &key,
                thing.work_continues.is_some(),
            ));
        }
        held.extend(run.is_none().then(no_run));
        held.extend(no_seat_takes(taking, run, now));
        held.extend(run.and_then(run_moves));
        let mut setup = self.setup_to_ask(store, asking, ASKS_FOR_NO_LANE);
        held.extend(claims_are_held(&mut setup, unit, run, now)?);
        let cap = QueueCap::of(run, setup.settings.queue_cap);
        if let Some(full) = Tracker::new(setup.store)
            .with_queue_cap(cap)
            .landing_queue_full(now)?
        {
            let on_the_owner = matches!(full, tracker::Wait::QueueFullOnTheOwner { .. });
            held.push(Held::new(
                Reason::LandingQueueFull,
                if on_the_owner {
                    Lasts::UntilSomeoneActs
                } else {
                    Lasts::WhileOthersWork
                },
                full.to_string(),
                "work that waits to land lands, or `up --queue-cap` raises the cap",
            ));
        }
        if let Some(run) = run.filter(|run| !run.past_until(now))
            && let Some(until) = run.until
            && lane::too_long_kinds(&setup, &self.programs, run, now)?.contains(&taking.kind)
        {
            held.push(Held::new(
                Reason::WontFit,
                Lasts::UntilSomeoneActs,
                format!(
                    "a unit of kind {} is not expected to finish before the run's stop time, {}",
                    taking.kind,
                    minute(until)
                ),
                "`up --until` gives the run a later stop time",
            ));
        }
        let tried_later = |pause: &lane::Pause| pause.next_try.is_none_or(|next| next > now);
        if let Some(pause) = lane::usage_pause(&setup, now)?.filter(tried_later) {
            let ends_when = match pause.next_try {
                Some(next) => format!(
                    "it is {}, or a lane is served when it tries at {}",
                    minute(pause.until),
                    minute(next)
                ),
                None => format!(
                    "it is {}, or a new reading shows more usage left",
                    minute(pause.until)
                ),
            };
            held.push(Held::new(
                Reason::UsagePause,
                Lasts::Until(pause.until),
                pause.why,
                ends_when,
            ));
        }
        if let Some(refused) = lane::github_outage(&setup, now) {
            held.push(Held::new(
                Reason::GithubOutage,
                Lasts::Until(refused.until),
                format!("GitHub could not be reached: {}", refused.why),
                format!("GitHub answers, tried next at {}", minute(refused.until)),
            ));
        }
        if thing.issue.is_some()
            && let Some(file) = self.gh.backoff.file()
            && let Some(refused) = lane::read_github(file).backing_off(now)
        {
            held.push(Held::new(
                Reason::GithubLimit,
                Lasts::Until(refused.until),
                format!("GitHub refused a call for its rate limit: {}", refused.why),
                format!("GitHub answers, tried next at {}", minute(refused.until)),
            ));
        }
        Ok(held)
    }
}

fn notes(thing: &Thing, taking: &Taking, run: Option<&Run>, asking: &Asking<'_>) -> Vec<String> {
    let mut notes = Vec::new();
    let mut kinds: Vec<&LaneKind> = Vec::new();
    for seat in &taking.seats {
        if !kinds.iter().any(|kind| kind.name() == seat.kind.name()) {
            kinds.push(&seat.kind);
        }
    }
    let looks = lane::looks(asking.state_dir);
    for kind in kinds {
        if !kind.work_is_listed() {
            notes.push(format!(
                "lanes of kind {} find work in a way only the factory's code knows, so whether they take it cannot be told",
                kind.name()
            ));
        }
        if let Some(failed) = looks.failed(kind.name())
            && run.is_some_and(|run| failed.at >= run.started_at)
        {
            notes.push(format!(
                "the last look for work of kind {} failed at {}: {}",
                kind.name(),
                minute(failed.at),
                failed.why
            ));
        }
    }
    if thing.issue.is_some() {
        let not_read = asking.not_read.iter();
        notes.extend(not_read.map(|part| part.line().trim_end().to_owned()));
        let told = |why: &&String| !asking.not_read.iter().any(|part| part.why == **why);
        notes.extend(asking.seen.unknown.iter().filter(told).cloned());
    }
    notes
}

fn read_past_the_listing(thing: &Thing, taking: &Taking) -> Vec<String> {
    let Some(at) = thing
        .issue
        .as_ref()
        .filter(|_| taking.only_from_listings && lane::is_read_past_the_listing(thing.place))
    else {
        return Vec::new();
    };
    let past = taking.listed.iter().filter(|listed| {
        let mut issues = listed.listing.issues.iter();
        listed.approved_by_others.is_none()
            && !listed.listing.complete
            && !issues.any(|issue| issue.number == at.number)
    });
    past.map(|listed| {
        format!(
            "it is not among the oldest {} open issues labelled {}, but lanes read it by itself {}; whether it is open with that label is not known here, and no lane takes it unless it is",
            listed.listing.issues.len(),
            listed.label,
            if thing.place.requeued_at_work {
                String::from("since it was requeued while a lane worked on it")
            } else {
                format!("for its priority, {}", thing.place.priority)
            }
        )
    })
    .collect()
}

fn resumes_not(unit: &Unit, run: Option<&Run>, now: Timestamp) -> Vec<Held> {
    let Some(run) = run else {
        return vec![no_run()];
    };
    let mut held: Vec<Held> = run_moves(run).into_iter().collect();
    if run.grace_ends().is_some_and(|ends| now >= ends) {
        held.push(Held::new(
            Reason::StopTime,
            Lasts::UntilSomeoneActs,
            "the run's stop time and its grace period have passed",
            "`up` gives the run a later stop time or starts a new one",
        ));
    }
    let lanes: Vec<u32> = run
        .wanted_lanes()
        .filter(|lane| run.labels_of(*lane).takes(&unit.labels))
        .collect();
    held.extend(all_are_down(run, &lanes, now));
    if lanes.is_empty() {
        held.push(Held::new(
            Reason::OtherLabels,
            Lasts::UntilSomeoneActs,
            format!(
                "it has {}, and the lanes take {}",
                joined(&unit.labels),
                run.labels()
            ),
            "`up --only` names a label it has, or `tracker label` gives it one the lanes take",
        ));
    }
    held
}

fn resumed_before(
    store: &mut Store,
    unit: &Unit,
    run: Option<&Run>,
    now: Timestamp,
) -> anyhow::Result<Vec<InLine>> {
    let tracker = Tracker::new(store);
    let kept_for = tracker.kept_for_their_sessions()?;
    let mut before = Vec::new();
    for waiting in tracker.waits(now)? {
        if waiting.unit == unit.id {
            break;
        }
        let (other, _) = tracker.show(waiting.unit)?;
        let taken = run.is_some_and(|run| {
            run.wanted_lanes()
                .any(|lane| run.labels_of(lane).takes(&other.labels))
        });
        if waiting.over && taken && !kept_for.contains_key(&waiting.unit) {
            before.push(InLine {
                issue: None,
                unit: Some(other.id),
                title: other.title,
            });
        }
    }
    Ok(before)
}

fn ahead(
    store: &mut Store,
    thing: &Thing,
    taking: &Taking,
    asking: &Asking<'_>,
) -> anyhow::Result<Option<Vec<InLine>>> {
    let queue = crate::status::queue(store, asking.clock.now(), asking.seen)?;
    if taking.only_from_listings {
        return Ok(thing
            .issue
            .as_ref()
            .zip(taking.label)
            .and_then(|(at, label)| {
                queue.issues_ahead_of(at, label, |labels| {
                    taking.seats.iter().any(|seat| seat.takes_labels(labels))
                })
            }));
    }
    Ok(thing.unit.as_ref().and_then(|unit| {
        queue.units_ahead_of(unit.id, |kind, labels| {
            taking.seats.iter().any(|seat| {
                seat.takes_labels(labels)
                    && seat
                        .kind
                        .unit_kinds()
                        .is_none_or(|kinds| kinds.iter().any(|taken| taken == kind))
            })
        })
    }))
}
