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
use crate::cues::{
    self, By, Called, Distance, Told, commands, failed, finished, paths, reads, uses, words as said,
};
use crate::document::words;
use crate::guide::Guide;
use crate::limits::{Limits, Room, file_to_read, named};
use crate::nested;

pub const DELIVERED: &str = "guide.delivered";
pub const HELD_BACK: &str = "guide.held_back";
const COMPACTED: &str = "guide.context_compacted";
const QUESTION: &str = "question";
const LOCK: &str = "guides.lock";
const NOT_HANDED_IN: &str = "Your work is not handed in yet: this is said once, before it is. Do what applies, or nothing if nothing does, then submit again.";

const STOPPED_ONCE: &str = "This call did not run. A guide stops a call only once, so that it is read first: the same call will now go through.";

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
    const LIMITS: Limits = Limits::USUAL;
    const MAY_STOP_EDITS: &'static [&'static str] = &[];
    const RETIRED_ONES_ARE_KEPT_IN: Option<&'static str> = None;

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
    const LIMITS: Limits = U::LIMITS;
    const MAY_STOP_EDITS: &'static [&'static str] = U::MAY_STOP_EDITS;
    const RETIRED_ONES_ARE_KEPT_IN: Option<&'static str> = U::RETIRED_ONES_ARE_KEPT_IN;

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
        && !may_be_called_for_by_a_shell_call(event, state_dir)
        && (is_after_a_compaction(event)
            || cues::may_call(event)
            || !cues::that_stop(event, U::MAY_STOP_EDITS).is_empty()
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
    let mut called = cues::called_for(event)?;
    let changed = together::changed_by_this_call(event, hand)?;
    if let Some(top) = changed.first().map(|changed| &changed.work_tree) {
        let paths: Vec<&Path> = changed.iter().map(|it| it.path.as_path()).collect();
        called.extend(called_for_by_changes::<U>(event, top, &paths)?);
    }
    deliver(event, hand, called, U::LIMITS)
}

pub fn called_for_by_changes<U: ForUnits>(
    event: &Event,
    top: &Path,
    changed: &[&Path],
) -> anyhow::Result<Vec<Called>> {
    let mut called = cues::called_for_by_changes(event, top, changed);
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

pub struct Chosen {
    pub whole: Vec<Called>,
    pub only_named: Vec<Called>,
}

impl Chosen {
    pub fn that_stop_a_new_session(called: Vec<Called>) -> Chosen {
        Chosen::of(new_ones_closest_first(called, &mut BTreeSet::new()), None)
    }

    pub fn for_a_new_session<U: ForUnits>(called: Vec<Called>, stopped_by: &Chosen) -> Chosen {
        let stopped_by = &stopped_by.whole;
        let mut had = stopped_by.iter().map(|it| key_of(&it.guide)).collect();
        let words_before = stopped_by.iter().map(|it| words(&it.guide.body)).sum();
        let new = new_ones_closest_first(called, &mut had);
        let guides = new.iter().map(|(_, it)| &it.guide);
        let room = U::LIMITS.room_for(guides, words_before);
        Chosen::of(new, Some(room))
    }

    fn of(new: Vec<(usize, Called)>, mut room: Option<Room>) -> Chosen {
        let (mut whole, only_named): (Vec<_>, Vec<_>) =
            new.into_iter().partition(|(_, Called { guide, .. })| {
                room.as_mut().is_none_or(|room| room.takes(&guide.body))
            });
        whole.sort_by_key(|(place, called)| {
            let place = match called.told {
                Told::ClosestFirst => 0,
                Told::AfterThoseInTheOrderCalled => *place,
            };
            let is_a_persons = called.guide.keeper().is_a_person();
            (is_a_persons, called.told, place)
        });
        let called = |all: Vec<(usize, Called)>| all.into_iter().map(|(_, it)| it).collect();
        Chosen {
            whole: called(whole),
            only_named: called(only_named),
        }
    }

    pub fn text(&self) -> String {
        let whole = self.whole.iter().map(Called::as_told);
        let only_named = self.only_named.iter().map(|it| named(&it.guide));
        in_one_text(&whole.chain(only_named).collect::<Vec<_>>())
    }
}

fn new_ones_closest_first(called: Vec<Called>, had: &mut BTreeSet<Key>) -> Vec<(usize, Called)> {
    let mut called: Vec<(usize, Called)> = called.into_iter().enumerate().collect();
    called.sort_by(|(_, one), (_, other)| how_far(one).cmp(&how_far(other)));
    called.retain(|(_, called)| had.insert(key_of(&called.guide)));
    called
}

fn in_one_text(told: &[String]) -> String {
    told.join("\n\n")
}

pub fn give<U: ForUnits>(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    if is_after_a_compaction(event) {
        return note_the_compaction(event, hand.state_dir());
    }
    let given = given_to::<U>(event.step.as_ref(), hand)?;
    let mut stops = cues::that_stop(event, U::MAY_STOP_EDITS);
    stops.retain(|called| given.has(&called.guide.name));
    if !stops.is_empty() {
        return stop_the_call(event, hand, stops);
    }
    let mut called = cues::called_for(event)?;
    called.extend(finished::called_for(event, hand.state_dir())?);
    called.retain(|called| given.has(&called.guide.name));
    if U::GIVES_INSTRUCTIONS {
        called.extend(nested::called_for(event)?);
    }
    Ok(
        match (deliver(event, hand, called, U::LIMITS)?, &event.moment) {
            (Answer::ForAgent(bodies), Moment::BeforeTool(_)) => {
                Answer::Refusal(format!("{bodies}\n\n{NOT_HANDED_IN}"))
            }
            (other, _) => other,
        },
    )
}

fn stop_the_call(
    event: &Event,
    hand: &Hand<'_, ()>,
    called: Vec<Called>,
) -> anyhow::Result<Answer> {
    let state_dir = hand.state_dir();
    let guides: Vec<Key> = called.iter().map(|it| key_of(&it.guide)).collect();
    let told = tell_until_the_hook_ends(event, hand, called, At::ACallToCome)?;
    if told.is_empty() {
        return Ok(Answer::Nothing);
    }
    let left = hand
        .time_left_to_answer()
        .unwrap_or(THE_LOG_IS_WRITTEN_WITHIN);
    wf::wait_until_logged(THE_LOG_IS_WRITTEN_WITHIN.min(left / 2));
    let text = in_one_text(&told);
    let known = Context::of(Reader::of(event), state_dir)?.stop_no_more(state_dir)?;
    Ok(if guides.iter().all(|guide| known.contains(guide)) {
        Answer::Refusal(stopped_with(&text))
    } else {
        Answer::ForAgent(text)
    })
}

pub fn stopped_with(text: &str) -> String {
    format!("{text}\n\n{STOPPED_ONCE}")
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
    let told = tell_new_ones(to, hand, called, At::Work(U::LIMITS))?;
    if told.is_empty() {
        return Ok(None);
    }
    wf::wait_until_logged(THE_LOG_IS_WRITTEN_WITHIN);
    drop(lock);
    Ok(Some(in_one_text(&told)))
}

pub fn were_perhaps_asked_for(event: &Event, _: &StateDir) -> bool {
    !event.session.is_empty() && ask::was_answered(event)
}

pub fn note_those_asked_for(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let returned = ask::guides_in_the_answer(event)?.into_iter();
    let called = returned.map(|guide| Called {
        guide,
        by: By::Question,
        distance: Distance::default(),
        told: Told::ClosestFirst,
    });
    tell_until_the_hook_ends(event, hand, called.collect(), At::AnAnswer)?;
    Ok(Answer::Nothing)
}

#[derive(Clone, Copy)]
enum At {
    Work(Limits),
    TheFinish(Limits),
    AnAnswer,
    ACallToCome,
}

impl At {
    fn is_a_call_to_come(self) -> bool {
        matches!(self, At::ACallToCome)
    }

    fn is_the_finish(self) -> bool {
        matches!(self, At::TheFinish(_))
    }
}

fn deliver(
    event: &Event,
    hand: &Hand<'_, ()>,
    called: Vec<Called>,
    limits: Limits,
) -> anyhow::Result<Answer> {
    let at = if finished::is_the_moment(event) {
        At::TheFinish(limits)
    } else {
        At::Work(limits)
    };
    let told = tell_until_the_hook_ends(event, hand, called, at)?;
    if told.is_empty() {
        return Ok(Answer::Nothing);
    }
    Ok(Answer::ForAgent(in_one_text(&told)))
}

fn tell_until_the_hook_ends(
    event: &Event,
    hand: &Hand<'_, ()>,
    called: Vec<Called>,
    at: At,
) -> anyhow::Result<Vec<String>> {
    if called.is_empty() {
        return Ok(Vec::new());
    }
    let lock = locked(hand.state_dir())?;
    let told = tell_new_ones(Reader::of(event), hand, called, at)?;
    if !told.is_empty() {
        hold_until_the_hook_ends(lock);
    }
    Ok(told)
}

fn tell_new_ones(
    to: Reader<'_>,
    hand: &Hand<'_, ()>,
    called: Vec<Called>,
    at: At,
) -> anyhow::Result<Vec<String>> {
    let step = to.step;
    let state_dir = hand.state_dir();
    let context = Context::of(to, state_dir)?;
    let Delivered {
        mut guides,
        words: words_before,
    } = context.delivered(state_dir)?;
    if at.is_a_call_to_come() {
        guides.extend(context.stop_no_more(state_dir)?);
    }
    let mut called = new_ones_closest_first(called, &mut guides);
    if called.is_empty() {
        return Ok(Vec::new());
    }
    let named_before = context.named(state_dir, at)?;
    if at.is_the_finish() {
        called.retain(|(_, called)| !named_before.contains(&key_of(&called.guide)));
    }
    let room = match at {
        At::Work(limits) | At::TheFinish(limits) => {
            Some(limits.room_for(called.iter().map(|(_, it)| &it.guide), words_before))
        }
        At::AnAnswer | At::ACallToCome => None,
    };
    let Chosen { whole, only_named } = Chosen::of(called, room);
    let keeps_words = lane::forgotten_on_request(state_dir, context.session).is_none();
    let mut told = Vec::new();
    for called in whole {
        let text = called.as_told();
        let Called { guide, by, .. } = called;
        let key = key_of(&guide);
        let cue = by.kind();
        let Logged {
            path,
            words: said,
            command,
            read,
            failed,
            uses,
        } = by.logged(keeps_words, &guide);
        tracing::info!(
            name: DELIVERED,
            unit = step.map(|step| step.unit.0),
            attempt = step.map(|step| step.attempt),
            effect = step.map(|step| step.effect),
            session = context.session,
            subagent = context.subagent,
            compactions = (context.compactions > 0).then_some(context.compactions),
            guide = guide.name,
            personal = key.personal,
            area = key.area,
            from = key.from,
            cue,
            path,
            words = said,
            command,
            read,
            failed,
            uses,
            stopped = at.is_a_call_to_come().then_some(true),
            body_words = words(&guide.body),
            "guide.delivered"
        );
        told.push(text);
    }
    for Called { guide, by, .. } in only_named {
        let key = key_of(&guide);
        if named_before.contains(&key) {
            continue;
        }
        let cue = by.kind();
        let file =
            (!guide.keeper().is_a_person()).then(|| file_to_read(&guide).display().to_string());
        let Logged {
            path,
            words: said,
            command,
            read,
            failed,
            uses,
        } = by.logged(keeps_words, &guide);
        tracing::info!(
            name: HELD_BACK,
            unit = step.map(|step| step.unit.0),
            attempt = step.map(|step| step.attempt),
            effect = step.map(|step| step.effect),
            session = context.session,
            subagent = context.subagent,
            compactions = (context.compactions > 0).then_some(context.compactions),
            guide = guide.name,
            personal = key.personal,
            area = key.area,
            from = key.from,
            cue,
            path,
            words = said,
            command,
            read,
            failed,
            uses,
            body_words = words(&guide.body),
            file,
            at_the_finish = at.is_the_finish(),
            "guide.held_back"
        );
        told.push(named(&guide));
    }
    Ok(told)
}

fn how_far(called: &Called) -> (bool, Distance, &Path, Option<&str>) {
    let guide = &called.guide;
    (
        guide.keeper().is_a_person(),
        called.distance,
        guide.file(),
        guide.from.as_deref(),
    )
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    guide: String,
    from: Option<String>,
    personal: Option<String>,
    area: Option<u64>,
}

fn key_of(guide: &Guide) -> Key {
    let personal = guide.keeper().logged();
    Key {
        guide: guide.name.clone(),
        from: guide.from.clone().filter(|_| personal.is_none()),
        area: personal
            .and(guide.from.as_ref())
            .and_then(|_| u64::try_from(guide.area()).ok()),
        personal: personal.map(str::to_owned),
    }
}

#[derive(Default)]
struct Logged {
    path: Option<String>,
    words: Option<String>,
    command: Option<String>,
    read: Option<String>,
    failed: Option<String>,
    uses: Option<String>,
}

impl By {
    fn kind(&self) -> &'static str {
        match self {
            By::Path(_) => paths::KIND.key,
            By::Finish(_) => finished::KEY,
            By::Words(_) => said::KIND.key,
            By::Command(_) => commands::KIND.key,
            By::Read(_) => reads::KIND.key,
            By::Failure(_) => failed::KEY,
            By::Uses { .. } => uses::KIND.key,
            By::Question => QUESTION,
        }
    }

    fn logged(self, keeps_words: bool, guide: &Guide) -> Logged {
        let keeps_the_guides_text = keeps_words && !guide.keeper().is_a_person();
        let mut cue = Logged::default();
        match self {
            By::Path(path) | By::Finish(path) => cue.path = Some(path.display().to_string()),
            By::Words(words) => cue.words = Some(words),
            By::Command(command) => cue.command = Some(command),
            By::Read(read) => cue.read = Some(read.display().to_string()),
            By::Failure(name) => cue.failed = Some(name),
            By::Uses { package, .. } => cue.uses = Some(package),
            By::Question => {}
        }
        Logged {
            path: cue.path.filter(|_| keeps_words),
            words: cue.words.filter(|_| keeps_the_guides_text),
            command: cue.command.filter(|_| keeps_the_guides_text),
            read: cue.read.filter(|_| keeps_words),
            failed: cue.failed,
            uses: cue.uses.filter(|_| keeps_the_guides_text),
        }
    }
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

impl<'e> Reader<'e> {
    fn of(event: &'e Event) -> Reader<'e> {
        Reader {
            session: &event.session,
            subagent: event.subagent.as_deref(),
            step: event.step,
        }
    }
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

    fn delivered(&self, state_dir: &Path) -> anyhow::Result<Delivered> {
        let rows = self.told(state_dir, DELIVERED)?;
        let words = rows
            .iter()
            .filter_map(|row| row.fields["body_words"].as_u64())
            .sum::<u64>();
        Ok(Delivered {
            guides: rows.iter().filter_map(key_logged_in).collect(),
            words: usize::try_from(words)?,
        })
    }

    fn stop_no_more(&self, state_dir: &Path) -> anyhow::Result<BTreeSet<Key>> {
        let mut rows = logged(state_dir, DELIVERED)?;
        rows.retain(|row| {
            self.is_of_the_same_agent(row)
                && (row.fields["stopped"] == true || self.is_since_the_last_compaction(row))
        });
        Ok(rows.iter().filter_map(key_logged_in).collect())
    }

    fn is_since_the_last_compaction(&self, row: &EventRow) -> bool {
        row.fields["compactions"].as_u64().unwrap_or(0) == self.compactions
    }

    fn named(&self, state_dir: &Path, at: At) -> anyhow::Result<BTreeSet<Key>> {
        Ok(self
            .told(state_dir, HELD_BACK)?
            .iter()
            .filter(|row| row.fields["at_the_finish"] == at.is_the_finish())
            .filter_map(key_logged_in)
            .collect())
    }

    fn told(&self, state_dir: &Path, name: &str) -> anyhow::Result<Vec<EventRow>> {
        let mut rows = logged(state_dir, name)?;
        rows.retain(|row| self.is_of_the_same_agent(row) && self.is_since_the_last_compaction(row));
        Ok(rows)
    }
}

struct Delivered {
    guides: BTreeSet<Key>,
    words: usize,
}

fn key_logged_in(row: &EventRow) -> Option<Key> {
    let text = |name: &str| row.fields[name].as_str().map(str::to_owned);
    Some(Key {
        guide: text("guide")?,
        from: text("from"),
        personal: text("personal"),
        area: row.fields["area"].as_u64(),
    })
}

pub fn has_delivered(state_dir: &Path, guide: &str) -> anyhow::Result<bool> {
    if !wf::log_path(state_dir).exists() {
        return Ok(false);
    }
    Ok(logged(state_dir, DELIVERED)?
        .iter()
        .any(|row| row.fields["guide"] == guide && row.fields["personal"].is_null()))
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
