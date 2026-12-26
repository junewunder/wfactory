use std::collections::BTreeSet;
use std::fs::File;
use std::marker::PhantomData;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::Context as _;
use logdb::EventRow;
use wf::hook::{Answer, Event, Moment, StartedBy, StateDir, Step};
use wf::{FailedHere, Hand};

use crate::ask;
use crate::checkout;
use crate::cues::{self, By, Called, failed, finished};
use crate::guide::Guide;
use crate::nested;

pub const DELIVERED: &str = "guide.delivered";
const COMPACTED: &str = "guide.context_compacted";
const LOCK: &str = "guides.lock";
const NOT_HANDED_IN: &str = "Your work is not handed in yet: this is said once, before it is. Do what applies, or nothing if nothing does, then submit again.";

const THE_LOG_IS_WRITTEN_WITHIN: Duration = Duration::from_secs(5);

static HELD_UNTIL_THE_HOOK_ENDS: Mutex<Option<File>> = Mutex::new(None);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    Every,
    Only(BTreeSet<String>),
    AllBut(BTreeSet<String>),
}

pub trait ForUnits {
    const GIVES_INSTRUCTIONS: bool = false;

    fn given_in(step: &Step, hand: &Hand<'_, ()>) -> anyhow::Result<Given>;
}

pub struct EveryGuide;

impl ForUnits for EveryGuide {
    fn given_in(_: &Step, _: &Hand<'_, ()>) -> anyhow::Result<Given> {
        Ok(Given::Every)
    }
}

pub struct WithInstructions<U>(PhantomData<U>);

impl<U: ForUnits> ForUnits for WithInstructions<U> {
    const GIVES_INSTRUCTIONS: bool = true;

    fn given_in(step: &Step, hand: &Hand<'_, ()>) -> anyhow::Result<Given> {
        U::given_in(step, hand)
    }
}

impl Given {
    fn has(&self, name: &str) -> bool {
        match self {
            Given::Every => true,
            Given::Only(names) => names.contains(name),
            Given::AllBut(names) => !names.contains(name),
        }
    }
}

pub fn is_called_for<U: ForUnits>(event: &Event, state_dir: &StateDir) -> bool {
    !event.session.is_empty()
        && (is_after_a_compaction(event)
            || cues::may_call(event)
            || (U::GIVES_INSTRUCTIONS && nested::may_call(event))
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

pub fn give_after_a_shell_call<U: ForUnits>(
    event: &Event,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Answer> {
    let changed = together::changed_by_this_call(event, hand)?;
    let Some(top) = changed.first().map(|changed| &changed.work_tree) else {
        return Ok(Answer::Nothing);
    };
    let paths: Vec<&Path> = changed.iter().map(|it| it.path.as_path()).collect();
    deliver(event, hand, called_for_by_changes::<U>(event, top, &paths)?)
}

pub fn called_for_by_changes<U: ForUnits>(
    event: &Event,
    top: &Path,
    changed: &[&Path],
) -> anyhow::Result<Vec<Called>> {
    let mut called = cues::called_for_by_changes(top, changed);
    if U::GIVES_INSTRUCTIONS {
        called.extend(nested::called_for_by_changes(event, top, changed)?);
    }
    Ok(called)
}

pub fn called_for_in_an_opened_session<U: ForUnits>(event: &Event) -> anyhow::Result<Vec<Called>> {
    let mut called = cues::called_for_in_an_opened_session(event)?;
    if U::GIVES_INSTRUCTIONS {
        called.extend(nested::called_for(event)?);
    }
    Ok(called)
}

#[derive(Default)]
pub struct Had(BTreeSet<(String, Option<String>)>);

impl Had {
    pub fn gets(&mut self, guide: &Guide) -> bool {
        self.0.insert((guide.name.clone(), guide.from.clone()))
    }
}

pub fn in_one_text(bodies: &[String]) -> String {
    bodies.join("\n\n")
}

pub fn give<U: ForUnits>(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    if is_after_a_compaction(event) {
        return note_the_compaction(event, hand.state_dir());
    }
    let given = given_to::<U>(event.step.as_ref(), hand)?;
    let mut called = cues::called_for(event)?;
    called.extend(finished::called_for(event, hand.state_dir())?);
    called.retain(|called| given.has(&called.guide.name));
    if U::GIVES_INSTRUCTIONS {
        called.extend(nested::called_for(event)?);
    }
    Ok(match (deliver(event, hand, called)?, &event.moment) {
        (Answer::ForAgent(bodies), Moment::BeforeTool(_)) => {
            Answer::Refusal(format!("{bodies}\n\n{NOT_HANDED_IN}"))
        }
        (other, _) => other,
    })
}

fn given_to<U: ForUnits>(step: Option<&Step>, hand: &Hand<'_, ()>) -> anyhow::Result<Given> {
    step.map_or(Ok(Given::Every), |step| U::given_in(step, hand))
}

pub fn explain<U: ForUnits>(
    failed: &FailedHere,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<String>> {
    let mut called = failed::called_for(failed)?;
    if called.is_empty() {
        return Ok(None);
    }
    let given = given_to::<U>(failed.step.as_ref(), hand)?;
    called.retain(|called| given.has(&called.guide.name));
    let lock = locked(hand.state_dir())?;
    let to = Reader {
        session: &failed.session,
        subagent: None,
        step: failed.step,
    };
    let bodies = note_new_ones(to, hand, called)?;
    if bodies.is_empty() {
        return Ok(None);
    }
    wf::wait_until_logged(THE_LOG_IS_WRITTEN_WITHIN);
    drop(lock);
    Ok(Some(in_one_text(&bodies)))
}

pub fn were_perhaps_asked_for(event: &Event, _: &StateDir) -> bool {
    !event.session.is_empty() && ask::was_answered(event)
}

pub fn note_those_asked_for(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let returned = ask::guides_in_the_answer(event)?.into_iter();
    let called = returned.map(|guide| Called {
        guide,
        by: By::Question,
    });
    note_until_the_hook_ends(event, hand, called.collect())?;
    Ok(Answer::Nothing)
}

fn deliver(event: &Event, hand: &Hand<'_, ()>, called: Vec<Called>) -> anyhow::Result<Answer> {
    let bodies = note_until_the_hook_ends(event, hand, called)?;
    if bodies.is_empty() {
        return Ok(Answer::Nothing);
    }
    Ok(Answer::ForAgent(in_one_text(&bodies)))
}

fn note_until_the_hook_ends(
    event: &Event,
    hand: &Hand<'_, ()>,
    called: Vec<Called>,
) -> anyhow::Result<Vec<String>> {
    if called.is_empty() {
        return Ok(Vec::new());
    }
    let lock = locked(hand.state_dir())?;
    let to = Reader {
        session: &event.session,
        subagent: event.subagent.as_deref(),
        step: event.step,
    };
    let bodies = note_new_ones(to, hand, called)?;
    if !bodies.is_empty() {
        hold_until_the_hook_ends(lock);
    }
    Ok(bodies)
}

fn note_new_ones(
    to: Reader<'_>,
    hand: &Hand<'_, ()>,
    called: Vec<Called>,
) -> anyhow::Result<Vec<String>> {
    let step = to.step;
    let context = Context::of(to, hand.state_dir())?;
    let mut had = context.delivered(hand.state_dir())?;
    let keeps_words = lane::forgotten_on_request(hand.state_dir(), context.session).is_none();
    let mut bodies = Vec::new();
    for Called { guide, by } in called {
        if !had.gets(&guide) {
            continue;
        }
        let (path, words, failed) = match by {
            By::Path(path) => (Some(path.display().to_string()), None, None),
            By::Words(words) => (None, Some(words), None),
            By::Failure(name) => (None, None, Some(name)),
            By::Question => (None, None, None),
        };
        tracing::info!(
            name: DELIVERED,
            unit = step.map(|step| step.unit.0),
            attempt = step.map(|step| step.attempt),
            effect = step.map(|step| step.effect),
            session = context.session,
            subagent = context.subagent,
            compactions = (context.compactions > 0).then_some(context.compactions),
            guide = guide.name,
            from = guide.from,
            path = path.filter(|_| keeps_words),
            words = words.filter(|_| keeps_words),
            failed,
            "guide.delivered"
        );
        bodies.push(guide.body);
    }
    Ok(bodies)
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

struct Reader<'e> {
    session: &'e str,
    subagent: Option<&'e str>,
    step: Option<Step>,
}

struct Context<'e> {
    session: &'e str,
    subagent: Option<&'e str>,
    compactions: u64,
}

impl<'e> Context<'e> {
    fn of(to: Reader<'e>, state_dir: &Path) -> anyhow::Result<Context<'e>> {
        let mut context = Context {
            session: to.session,
            subagent: to.subagent,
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

    fn delivered(&self, state_dir: &Path) -> anyhow::Result<Had> {
        let text = |row: &EventRow, name: &str| row.fields[name].as_str().map(str::to_owned);
        let delivered = logged(state_dir, DELIVERED)?
            .iter()
            .filter(|row| self.is_of_the_same_agent(row))
            .filter(|row| row.fields["compactions"].as_u64().unwrap_or(0) == self.compactions)
            .filter_map(|row| Some((text(row, "guide")?, text(row, "from"))))
            .collect();
        Ok(Had(delivered))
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
