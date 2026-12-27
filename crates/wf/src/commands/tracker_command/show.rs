use jiff::tz::TimeZone;
use machines::unit::State;
use serde::Serialize;
use tracker::{
    AttemptsLeft, Candidate, Child, Need, Needed, On, Parent, Standing, Stands, TIME_PREFIX,
    ToldMessage, Tracker, Transition, Unit, UnitId, Waiting as UnitWait,
};

use super::history::history;
use super::local_times::LocalTimes;
use super::needs::need_line_on;
use super::sessions::SessionRan;
use super::tell::told_line;
use super::units::{child_line, describe_with_time, labels_cell};
use super::whereabouts::Whereabouts;
use crate::commands::{Call, open_store};
use crate::like::{made_from_line, made_like_line};
use crate::output::Render;

pub(super) fn show(id: UnitId, call: Call<'_>) -> anyhow::Result<()> {
    let now = call.now;
    let mut store = open_store(call.state_dir, now)?;
    let last_attempt = lane::last_attempt_steps(store.sql()?, id)?;
    let sessions = lane::sessions_ran(store.sql()?, call.state_dir, id)?;
    let whereabouts = Whereabouts::of(&store, call.state_dir, id, &sessions)?;
    let (unit, transitions) = Tracker::new(&mut store).show(id)?;
    let attempts = AttemptsLeft::of(store.sql()?, &unit, call.factory.max_attempts)?;
    let tracker = Tracker::new(&mut store);
    let kept_for_session = tracker
        .kept_for_the_session_that_asked(id)?
        .filter(|_| matches!(unit.state, State::Queued | State::Waiting));
    let shown = Shown {
        issue_people: transitions
            .iter()
            .rev()
            .take_while(|moved| moved.attempt == unit.attempt)
            .find_map(|moved| moved.issue_people.clone()),
        unit,
        kept_for_session,
        whereabouts,
        attempts,
        needs: tracker.needs(id, now)?,
        waiting: tracker.wait_of(id, now)?,
        parent: tracker.parent_of(id)?,
        children: tracker.children(id)?,
        made_like: tracker.made_like(id)?,
        made_from: tracker.made_from(id)?,
        undoes: tracker.undoes(id)?,
        undone_by: tracker.undone_by(id)?,
        told: tracker.told(id)?,
        transitions,
        candidates: tracker.candidates(id)?,
        last_attempt,
        sessions: sessions.into_iter().map(SessionRan::from).collect(),
    };
    call.out.show(&shown)
}

#[derive(Debug, Serialize)]
struct Shown {
    #[serde(flatten)]
    issue_people: Option<tracker::IssuePeople>,
    unit: Unit,
    #[serde(flatten)]
    whereabouts: Whereabouts,
    #[serde(skip_serializing_if = "Option::is_none")]
    attempts: Option<AttemptsLeft>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kept_for_session: Option<String>,
    needs: Vec<Need>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting: Option<UnitWait>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<Parent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    children: Vec<Child>,
    #[serde(skip_serializing_if = "Option::is_none")]
    made_like: Option<Unit>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    made_from: Vec<Unit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    undoes: Option<Unit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    undone_by: Option<Unit>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    told: Vec<ToldMessage>,
    transitions: Vec<Transition>,
    candidates: Vec<Candidate>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    last_attempt: Vec<lane::AttemptStep>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sessions: Vec<SessionRan>,
}

fn candidate_line(candidate: &Candidate) -> String {
    let ending = match (&candidate.landed, &candidate.refusal) {
        (Some(landed), _) => format!("landed {landed}"),
        (None, Some(refusal)) => match serde_json::from_value::<lane::Refusal>(refusal.clone()) {
            Ok(refusal) => format!("refused: {}", refusal.describe()),
            Err(_) => format!("refused: {refusal}"),
        },
        (None, None) => String::from("not landed"),
    };
    let put_backs = match candidate.put_backs {
        0 => String::new(),
        n => format!(", put back {n} times"),
    };
    format!(
        "candidate {} (attempt {}) at {} on {}: {ending}{put_backs}",
        candidate.id, candidate.attempt, candidate.commit, candidate.base
    )
}

fn on_locally(on: &On, times: &LocalTimes) -> String {
    match on {
        On::Time(at) => format!("{TIME_PREFIX}{}", times.as_a_need_is_written(*at)),
        _ => on.to_string(),
    }
}

fn needed_locally(needed: &Needed, times: &mut LocalTimes) -> String {
    let on = on_locally(&needed.on(), times);
    match needed {
        Needed::Time { passed: true, .. } => format!("{on} (passed)"),
        Needed::Time { passed: false, .. } => format!("{on} (not yet)"),
        Needed::Probe { probed, .. } => {
            format!("{on} ({})", times.first_time_in(&probed.to_string()))
        }
        Needed::Unit { .. } | Needed::Question { .. } => needed.to_string(),
    }
}

fn standing_locally(thing: &Standing, times: &mut LocalTimes) -> Standing {
    let mut thing = thing.clone();
    if let Stands::Going { now }
    | Stands::GoesOnWithoutTheOwner { now }
    | Stands::WaitsFor { now, .. }
    | Stands::NeedsAPerson { now } = &mut thing.stands
    {
        *now = times.first_time_in(now);
    }
    thing
}

fn wait_lines(
    waiting: &UnitWait,
    kept_for_session: Option<&str>,
    times: &mut LocalTimes,
) -> Vec<String> {
    let mut lines = vec![format!(
        "waits since {} (attempt {}, step {}) on:",
        times.say(waiting.since),
        waiting.attempt,
        waiting.effect
    )];
    for thing in &waiting.things {
        let on = on_locally(&thing.on, times);
        let Standing { title, stands, .. } = standing_locally(thing, times);
        lines.push(format!("  {on} {title:?}: {stands}"));
    }
    if waiting.wake_on_stalled {
        lines.push(String::from(
            "  wakes as soon as a unit it waits on is stuck or parked",
        ));
    }
    if let Some(at) = waiting.give_up_at {
        lines.push(format!("  gives up waiting at {}", times.say(at)));
    }
    if waiting.over {
        lines.push(kept_for_session.map_or_else(
            || String::from("the wait is over: a lane resumes it next"),
            |session| {
                format!(
                    "the wait is over: {}",
                    crate::wish::kept_after_its_wait(waiting.unit, session)
                )
            },
        ));
    } else {
        if let Some(owner) = waiting.only_the_operator_moves() {
            let who = if waiting.people().is_empty() {
                "only the owner can move it"
            } else {
                "waits on you"
            };
            lines.push(format!(
                "{who}: {}",
                owner
                    .iter()
                    .map(|thing| standing_locally(thing, times).for_the_operator())
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
        if waiting.waits_on_others() {
            for thing in &waiting.things {
                if let Stands::WaitsFor {
                    you: false, people, ..
                } = &thing.stands
                {
                    lines.push(format!(
                        "waits on others: {} ({})",
                        people.join(", "),
                        thing.on
                    ));
                }
            }
        }
    }
    lines
}

impl Render for Shown {
    fn human(&self) -> String {
        let times = &mut LocalTimes::new(TimeZone::system());
        let mut lines = vec![
            describe_with_time(&self.unit, |until| times.say(until)),
            format!("title: {}", self.unit.title),
        ];
        lines.extend(self.whereabouts.lines());
        lines.extend([
            format!("kind: {}", self.unit.kind),
            format!("created: {}", times.say(self.unit.created_at)),
            format!("priority: {}", self.unit.priority),
            format!("labels: {}", labels_cell(&self.unit)),
        ]);
        if let Some(attempts) = &self.attempts {
            let attempts = times.first_time_in(&attempts.to_string());
            lines.push(format!("attempts left: {attempts}"));
        }
        if let Some(key) = &self.unit.key {
            lines.push(format!("key: {key}"));
        }
        if let Some(people) = &self.issue_people {
            lines.push(format!("asked by: {}", people.asked_by));
            lines.push(format!("approved by: {}", people.approved_by));
        }
        if let Some(parent) = &self.parent {
            lines.push(format!(
                "filed by unit {} {:?} ({}) under key {}",
                parent.unit.id, parent.unit.title, parent.unit.state, parent.key
            ));
        }
        lines.extend(self.made_like.iter().map(made_like_line));
        lines.extend(self.made_from.iter().map(made_from_line));
        lines.extend(self.undoes.iter().map(|undone| {
            format!(
                "undoes unit {} {:?} ({})",
                undone.id, undone.title, undone.state
            )
        }));
        lines.extend(
            self.undone_by
                .iter()
                .map(|by| format!("undone by unit {} {:?} ({})", by.id, by.title, by.state)),
        );
        if !self.unit.payload.is_null() {
            lines.push(format!("payload: {}", self.unit.payload));
        }
        if let Some(commit) = &self.unit.starts_from {
            lines.push(format!("starts from: {commit}"));
        }
        lines.extend(
            self.needs
                .iter()
                .map(|need| need_line_on(need, &needed_locally(&need.on, times))),
        );
        if let Some(waiting) = &self.waiting {
            lines.extend(wait_lines(waiting, self.kept_for_session.as_deref(), times));
        } else if let Some(session) = &self.kept_for_session {
            lines.push(crate::wish::kept_in_the_queue(self.unit.id, session));
        }
        lines.extend(self.told.iter().map(|message| told_line(message, times)));
        if !self.children.is_empty() {
            lines.push(format!("children ({}):", self.children.len()));
            lines.extend(self.children.iter().map(child_line));
        }
        if !self.unit.body.is_empty() {
            lines.push(String::new());
            lines.push(self.unit.body.clone());
        }
        if !self.candidates.is_empty() {
            lines.push(String::new());
            lines.extend(self.candidates.iter().map(candidate_line));
        }
        if !self.last_attempt.is_empty() {
            lines.push(String::new());
            lines.push(format!("last attempt ({}):", self.unit.attempt));
            lines.extend(self.last_attempt.iter().map(|step| format!("  {step}")));
        }
        if !self.sessions.is_empty() {
            lines.push(String::new());
            lines.push(String::from("sessions:"));
            lines.extend(self.sessions.iter().flat_map(SessionRan::lines));
        }
        lines.push(String::new());
        lines.push(history(&self.transitions, times.starting_over()));
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use jiff::tz::{TimeZone, offset};
    use tracker::{On, Standing, Stands, UnitId, Waiting};

    use super::{LocalTimes, wait_lines};

    #[test]
    fn a_wait_tells_every_time_of_its_own_as_the_clock_does() {
        let at = |text: &str| text.parse::<Timestamp>().unwrap();
        let until = at("2026-12-01T12:00:00Z");
        let thing = |on, title: &str, now: &str| Standing {
            on,
            title: String::from(title),
            stands: Stands::Going {
                now: String::from(now),
            },
        };
        let dry = On::Probe {
            name: String::from("dry"),
            arg: String::from("paint"),
        };
        let waiting = Waiting {
            unit: UnitId(1),
            attempt: 1,
            effect: 4,
            since: at("2026-12-01T09:00:00.5Z"),
            wake_on_stalled: false,
            give_up_at: Some(at("2026-12-02T09:00:00Z")),
            things: vec![
                thing(
                    dry,
                    "dry",
                    "not met when checked at 2026-12-01T10:00:00Z: wet at 2026-12-01T09:59:00Z",
                ),
                thing(On::Time(until), "the clock", &format!("until {until}")),
            ],
            over: false,
            gave_up: false,
            unread_from_another_build: false,
        };
        let mut times = LocalTimes::new(TimeZone::fixed(offset(1)));
        assert_eq!(
            wait_lines(&waiting, None, &mut times),
            [
                "waits since 2026-12-01 10:00:00 +01 (attempt 1, step 4) on:",
                "  probe:dry:paint \"dry\": still going (not met when checked at 11:00:00: wet at 2026-12-01T09:59:00Z)",
                "  after:2026-12-01T13:00:00+01:00 \"the clock\": still going (until 13:00:00)",
                "  gives up waiting at 2026-12-02 10:00:00 +01",
            ]
        );
    }
}
