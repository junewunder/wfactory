use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;
use std::sync::Mutex;

use anyhow::Context as _;
use logdb::EventRow;
use wf::Hand;
use wf::hook::{Answer, Event, Moment, StartedBy, StateDir, Step};

use crate::checkout;
use crate::cues::{self, Called, finished};

pub const DELIVERED: &str = "guide.delivered";
const COMPACTED: &str = "guide.context_compacted";
const LOCK: &str = "guides.lock";
const NOT_HANDED_IN: &str = "Your work is not handed in yet: this is said once, before it is. Do what applies, or nothing if nothing does, then submit again.";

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

pub fn is_called_for(event: &Event, state_dir: &StateDir) -> bool {
    !event.session.is_empty()
        && (is_after_a_compaction(event)
            || cues::called_for(event).next().is_some()
            || is_called_for_at_the_finish(event, state_dir))
}

fn is_called_for_at_the_finish(event: &Event, state_dir: &StateDir) -> bool {
    finished::is_the_moment(event)
        && state_dir
            .find()
            .and_then(|state_dir| finished::called_for(event, &state_dir))
            .map_or(true, |called| !called.is_empty())
}

pub fn needs_notes_in_a_lane(event: &Event, state_dir: &StateDir) -> bool {
    together::concerned_in_a_lane(event, state_dir) && checkout::has_one_for_the_finish()
}

fn is_after_a_compaction(event: &Event) -> bool {
    event.moment == Moment::SessionStarts(StartedBy::Compacted)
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
    if is_after_a_compaction(event) {
        return note_the_compaction(event, hand.state_dir());
    }
    let given = match &event.step {
        Some(step) => U::given_in(step, hand)?,
        None => Given::Every,
    };
    let mut called: Vec<Called> = cues::called_for(event).collect();
    called.extend(finished::called_for(event, hand.state_dir())?);
    for Called { guides, .. } in &mut called {
        guides.retain(|guide| given.has(&guide.name));
    }
    Ok(match (deliver(event, hand, called)?, &event.moment) {
        (Answer::ForAgent(bodies), Moment::BeforeTool(_)) => {
            Answer::Refusal(format!("{bodies}\n\n{NOT_HANDED_IN}"))
        }
        (other, _) => other,
    })
}

fn deliver(event: &Event, hand: &Hand<'_, ()>, called: Vec<Called>) -> anyhow::Result<Answer> {
    if called.iter().all(|called| called.guides.is_empty()) {
        return Ok(Answer::Nothing);
    }
    let lock = locked(hand.state_dir())?;
    let context = Context::of(event, hand.state_dir())?;
    let mut had = context.delivered(hand.state_dir())?;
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
                session = context.session,
                subagent = context.subagent,
                compactions = (context.compactions > 0).then_some(context.compactions),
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
    hold_until_the_hook_ends(lock);
    Ok(Answer::ForAgent(bodies.join("\n\n")))
}

fn note_the_compaction(event: &Event, state_dir: &Path) -> anyhow::Result<Answer> {
    let lock = locked(state_dir)?;
    tracing::info!(
        name: COMPACTED,
        unit = event.step.map(|step| step.unit.0),
        attempt = event.step.map(|step| step.attempt),
        effect = event.step.map(|step| step.effect),
        session = event.session,
        subagent = event.subagent,
        "guide.context_compacted"
    );
    hold_until_the_hook_ends(lock);
    Ok(Answer::Nothing)
}

fn hold_until_the_hook_ends(lock: File) {
    if let Ok(mut held) = HELD_UNTIL_THE_HOOK_ENDS.lock() {
        *held = Some(lock);
    }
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

struct Context<'e> {
    session: &'e str,
    subagent: Option<&'e str>,
    compactions: u64,
}

impl<'e> Context<'e> {
    fn of(event: &'e Event, state_dir: &Path) -> anyhow::Result<Context<'e>> {
        let mut context = Context {
            session: &event.session,
            subagent: event.subagent.as_deref(),
            compactions: 0,
        };
        for row in logged(state_dir, COMPACTED)? {
            if context.is_of_the_same_agent(&row) {
                context.compactions += 1;
            }
        }
        Ok(context)
    }

    fn is_of_the_same_agent(&self, row: &EventRow) -> bool {
        row.fields["session"] == self.session && row.fields["subagent"].as_str() == self.subagent
    }

    fn delivered(&self, state_dir: &Path) -> anyhow::Result<BTreeSet<String>> {
        Ok(logged(state_dir, DELIVERED)?
            .iter()
            .filter(|row| self.is_of_the_same_agent(row))
            .filter(|row| row.fields["compactions"].as_u64().unwrap_or(0) == self.compactions)
            .filter_map(|row| row.fields["guide"].as_str().map(str::to_owned))
            .collect())
    }
}

fn logged(state_dir: &Path, name: &str) -> anyhow::Result<Vec<EventRow>> {
    logdb::Reader::open(&wf::log_path(state_dir), None)
        .and_then(|log| {
            log.events(&logdb::Filter {
                name: Some(name.to_owned()),
                limit: u32::MAX,
                ..logdb::Filter::default()
            })
        })
        .context("cannot read which guides the session was given")
}
