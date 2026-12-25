use serde::Serialize;
use tracker::{
    AttemptsLeft, Candidate, Child, Need, Parent, ToldMessage, Tracker, Transition, Unit, UnitId,
    Waiting as UnitWait,
};

use super::history::history;
use super::needs::need_line;
use super::sessions::SessionRan;
use super::tell::told_line;
use super::units::{child_line, describe, labels_cell};
use crate::commands::{Call, open_store};
use crate::like::{made_from_line, made_like_line};
use crate::output::Render;

pub(super) fn show(id: UnitId, call: Call<'_>) -> anyhow::Result<()> {
    let now = call.now;
    let mut store = open_store(call.state_dir, now)?;
    let last_attempt = lane::last_attempt_steps(store.sql()?, id)?;
    let sessions = lane::sessions_ran(store.sql()?, call.state_dir, id)?
        .into_iter()
        .map(SessionRan::from)
        .collect();
    let (unit, transitions) = Tracker::new(&mut store).show(id)?;
    let attempts = AttemptsLeft::of(store.sql()?, &unit, call.factory.max_attempts)?;
    let tracker = Tracker::new(&mut store);
    let shown = Shown {
        unit,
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
        sessions,
    };
    call.out.show(&shown)
}

#[derive(Debug, Serialize)]
struct Shown {
    unit: Unit,
    #[serde(skip_serializing_if = "Option::is_none")]
    attempts: Option<AttemptsLeft>,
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

fn wait_lines(waiting: &UnitWait) -> Vec<String> {
    let mut lines = vec![format!(
        "waits since {} (attempt {}, step {}) on:",
        waiting.since, waiting.attempt, waiting.effect
    )];
    lines.extend(waiting.things.iter().map(|thing| format!("  {thing}")));
    if waiting.wake_on_stalled {
        lines.push(String::from(
            "  wakes as soon as a unit it waits on is stuck or parked",
        ));
    }
    if let Some(at) = waiting.give_up_at {
        lines.push(format!("  gives up waiting at {at}"));
    }
    if waiting.over {
        lines.push(String::from("the wait is over: a lane resumes it next"));
    } else if let Some(owner) = waiting.only_the_owner_moves() {
        lines.push(format!(
            "only the owner can move it: {}",
            owner
                .iter()
                .map(|thing| thing.for_the_owner())
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    lines
}

impl Render for Shown {
    fn human(&self) -> String {
        let mut lines = vec![
            describe(&self.unit),
            format!("title: {}", self.unit.title),
            format!("kind: {}", self.unit.kind),
            format!("created: {}", self.unit.created_at),
            format!("priority: {}", self.unit.priority),
            format!("labels: {}", labels_cell(&self.unit)),
        ];
        if let Some(attempts) = &self.attempts {
            lines.push(format!("attempts left: {attempts}"));
        }
        if let Some(key) = &self.unit.key {
            lines.push(format!("key: {key}"));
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
        lines.extend(self.needs.iter().map(need_line));
        if let Some(waiting) = &self.waiting {
            lines.extend(wait_lines(waiting));
        }
        lines.extend(self.told.iter().map(told_line));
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
        lines.push(history(&self.transitions));
        lines.join("\n")
    }
}
