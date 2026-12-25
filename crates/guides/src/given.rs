use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;
use std::sync::Mutex;

use anyhow::Context;
use wf::Hand;
use wf::hook::{Answer, Event, Moment, StateDir, Step};

use crate::cues::{self, Called};

pub const DELIVERED: &str = "guide.delivered";
const LOCK: &str = "guides.lock";

static HELD_UNTIL_THE_HOOK_ENDS: Mutex<Option<File>> = Mutex::new(None);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    Every,
    Only(BTreeSet<String>),
}

pub trait ForUnits {
    fn given_in(step: &Step, hand: &Hand<'_, ()>) -> anyhow::Result<Given>;
}

pub struct EveryGuide;

impl ForUnits for EveryGuide {
    fn given_in(_: &Step, _: &Hand<'_, ()>) -> anyhow::Result<Given> {
        Ok(Given::Every)
    }
}

impl Given {
    fn has(&self, name: &str) -> bool {
        match self {
            Given::Every => true,
            Given::Only(names) => names.contains(name),
        }
    }
}

pub fn is_called_for(event: &Event, _: &StateDir) -> bool {
    !event.session.is_empty() && cues::called_for(event).next().is_some()
}

pub fn may_be_called_for_by_a_shell_call(event: &Event, _: &StateDir) -> bool {
    let Moment::AfterTool { call, .. } = &event.moment else {
        return false;
    };
    event.app.shell_command(call).is_some() && together::looks_after(event)
}

pub fn give_after_a_shell_call(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let changed = together::changed_by_this_call(event, hand)?;
    deliver(event, hand, cues::called_for_by_changes(&changed))
}

pub fn give<U: ForUnits>(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let given = match &event.step {
        Some(step) => U::given_in(step, hand)?,
        None => Given::Every,
    };
    let mut called: Vec<Called> = cues::called_for(event).collect();
    for Called { guides, .. } in &mut called {
        guides.retain(|guide| given.has(&guide.name));
    }
    deliver(event, hand, called)
}

fn deliver(event: &Event, hand: &Hand<'_, ()>, called: Vec<Called>) -> anyhow::Result<Answer> {
    if called.iter().all(|called| called.guides.is_empty()) {
        return Ok(Answer::Nothing);
    }
    let lock = locked(hand.state_dir())?;
    let mut had = delivered_to(hand.state_dir(), &event.session)?;
    let keeps_words = lane::forgotten_on_request(hand.state_dir(), &event.session).is_none();
    let mut bodies = Vec::new();
    for Called { path, guides } in called {
        for guide in guides {
            if !had.insert(guide.name.clone()) {
                continue;
            }
            tracing::info!(
                name: DELIVERED,
                unit = event.step.map(|step| step.unit.0),
                attempt = event.step.map(|step| step.attempt),
                effect = event.step.map(|step| step.effect),
                session = event.session,
                guide = guide.name,
                path = keeps_words.then(|| path.display().to_string()),
                "guide.delivered"
            );
            bodies.push(guide.body);
        }
    }
    if bodies.is_empty() {
        return Ok(Answer::Nothing);
    }
    if let Ok(mut held) = HELD_UNTIL_THE_HOOK_ENDS.lock() {
        *held = Some(lock);
    }
    Ok(Answer::ForAgent(bodies.join("\n\n")))
}

fn locked(state_dir: &Path) -> anyhow::Result<File> {
    let path = state_dir.join(LOCK);
    let cannot = || format!("cannot lock {}", path.display());
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(cannot)?;
    lock.lock().with_context(cannot)?;
    Ok(lock)
}

fn delivered_to(state_dir: &Path, session: &str) -> anyhow::Result<BTreeSet<String>> {
    let events = logdb::Reader::open(&wf::log_path(state_dir), None)
        .and_then(|log| {
            log.events(&logdb::Filter {
                name: Some(DELIVERED.to_owned()),
                limit: u32::MAX,
                ..logdb::Filter::default()
            })
        })
        .context("cannot read which guides the session was given")?;
    Ok(events
        .iter()
        .filter(|event| event.fields["session"] == session)
        .filter_map(|event| event.fields["guide"].as_str().map(str::to_owned))
        .collect())
}
