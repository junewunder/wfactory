use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use facts::past::{Logged, Of, PastSession, Transcripts};
use jiff::Timestamp;
use logdb::EventRow;
use serde::Serialize;
use wf::Hand;

use super::{guide_of, is_of_the_repos_guide};
use crate::asked::{Asked, Avoided, Sign};
use crate::checkout::tree_around;
use crate::cues::{self, paths};
use crate::given::{DELIVERED, HELD_BACK};
use crate::guide::Guide;
use crate::names::history::History;
use crate::tried::{Act, FAILURES_ARE_NOT_KEPT, Past, may_come_to};

const FEWEST_TO_COMPARE: usize = 10;
const MANY_LEFT_IT_UNDONE: usize = 5;
const CALLS_IT_MAY_END_WITHIN: usize = 1;
const NOT_THE_CAUSE: &str =
    "Other things changed too, so this does not say that the guide is the cause";
const HISTORY_IS_CUT: &str = "when the guide began is not known, since this clone does not have all of its history: get the rest with git fetch --unshallow";

#[derive(Debug, Serialize)]
pub struct Effect {
    #[serde(flatten)]
    asked: Asked,
    got: Side,
    before: Option<Side>,
    why_no_before: Option<&'static str>,
    comparison: Option<Comparison>,
}

#[derive(Debug, Default, Serialize)]
struct Side {
    sessions: usize,
    did: usize,
    ended_within_one_call: usize,
    not_known: usize,
}

#[derive(Debug, Serialize)]
struct Comparison {
    got_percent: usize,
    before_percent: usize,
    note: &'static str,
}

#[derive(Debug, Serialize)]
pub struct LeftUndone<'g> {
    guide: &'g str,
    did_not: usize,
    sessions: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Did,
    DidNot,
    EndedWithinOneCall,
    NotKnown,
}

struct Measured<'g> {
    asked: &'g Asked,
    guides: Vec<&'g Guide>,
    first_told: BTreeMap<String, Timestamp>,
    got_in_the_window: BTreeSet<&'g str>,
    began: Result<Timestamp, &'static str>,
    got: Side,
    before: Side,
}

pub fn by_guide(
    guides: &[Guide],
    delivered: &[EventRow],
    log: &logdb::Reader,
    hand: &Hand<'_>,
) -> anyhow::Result<BTreeMap<String, Effect>> {
    let mut measured: BTreeMap<&str, Measured<'_>> = BTreeMap::new();
    for guide in guides {
        if let Some(asked) = &guide.asked {
            measured
                .entry(&guide.name)
                .or_insert_with(|| Measured::by(asked))
                .guides
                .push(guide);
        }
    }
    if measured.is_empty() {
        return Ok(BTreeMap::new());
    }
    for row in delivered {
        if let Some((measured, session)) = guide_of(row)
            .and_then(|name| measured.get_mut(name))
            .zip(row.fields["session"].as_str())
        {
            measured.got_in_the_window.insert(session);
        }
    }
    let first_named = find_first_told(&mut measured, log)?;
    find_when_each_began(&mut measured, &first_named, hand)?;

    let mut past = Past::of(hand, &Logged::read(hand.state_dir())?)?;
    let transcripts = Transcripts::find(hand)?;
    count_those_that_got_it(&mut measured, &mut past, &transcripts)?;
    count_those_before_it(&mut measured, &mut past, &transcripts)?;
    Ok(measured
        .into_iter()
        .map(|(name, measured)| (name.to_owned(), measured.effect()))
        .collect())
}

fn find_first_told(
    measured: &mut BTreeMap<&str, Measured<'_>>,
    log: &logdb::Reader,
) -> anyhow::Result<BTreeMap<String, Timestamp>> {
    let mut first_named = BTreeMap::new();
    for event in [DELIVERED, HELD_BACK] {
        for row in log.events(&logdb::Filter {
            name: Some(event.to_owned()),
            limit: u32::MAX,
            ..logdb::Filter::default()
        })? {
            if !is_of_the_repos_guide(&row) {
                continue;
            }
            let Some((name, measured)) =
                guide_of(&row).and_then(|name| Some((name, measured.get_mut(name)?)))
            else {
                continue;
            };
            let at = Timestamp::from_microsecond(row.at_micros)?;
            let earliest = |known: &mut Timestamp| *known = at.min(*known);
            first_named
                .entry(name.to_owned())
                .and_modify(earliest)
                .or_insert(at);
            if let (DELIVERED, Some(session)) = (event, row.fields["session"].as_str()) {
                measured
                    .first_told
                    .entry(session.to_owned())
                    .and_modify(earliest)
                    .or_insert(at);
            }
        }
    }
    Ok(first_named)
}

fn find_when_each_began(
    measured: &mut BTreeMap<&str, Measured<'_>>,
    first_named: &BTreeMap<String, Timestamp>,
    hand: &Hand<'_>,
) -> anyhow::Result<()> {
    let tree = tree_around(hand.root()?)?;
    let history = History::of(&tree)?;
    let files: BTreeSet<&Path> = measured
        .values()
        .flat_map(|measured| &measured.guides)
        .map(|guide| guide.file())
        .collect();
    let added = history.added(&files)?;
    for (name, measured) in measured {
        let committed = measured
            .guides
            .iter()
            .filter_map(|guide| added.get(guide.file()));
        measured.began = if !measured.guides.iter().any(|it| cues::can_be_judged(it)) {
            Err(FAILURES_ARE_NOT_KEPT)
        } else if !history.is_whole {
            Err(HISTORY_IS_CUT)
        } else {
            let known = committed.chain(first_named.get(*name)).min();
            Ok(known.copied().unwrap_or_else(|| hand.now()))
        };
    }
    Ok(())
}

fn count_those_that_got_it(
    measured: &mut BTreeMap<&str, Measured<'_>>,
    past: &mut Past<'_>,
    transcripts: &Transcripts,
) -> anyhow::Result<()> {
    let wanted: BTreeSet<&str> = measured
        .values()
        .flat_map(|measured| measured.got_in_the_window.iter().copied())
        .collect();
    let mut read = BTreeSet::new();
    transcripts.each_of(&wanted, |session| {
        let acts = past.acts_of(&session)?;
        for measured in measured.values_mut() {
            if measured.got_in_the_window.contains(session.id.as_str())
                && let Some(told) = measured.first_told.get(&session.id).copied()
            {
                let verdict = measured.verdict(&session, &acts, told);
                measured.got.add(verdict);
            }
        }
        read.insert(session.id);
        Ok(())
    })?;
    for measured in measured.values_mut() {
        let unread = |session: &&&str| !read.contains(**session);
        measured.got.not_known += measured.got_in_the_window.iter().filter(unread).count();
    }
    Ok(())
}

fn count_those_before_it(
    measured: &mut BTreeMap<&str, Measured<'_>>,
    past: &mut Past<'_>,
    transcripts: &Transcripts,
) -> anyhow::Result<()> {
    let latest = measured.values().filter_map(|it| it.began.ok()).max();
    let Some(latest) = latest else {
        return Ok(());
    };
    transcripts.each_that_ended_before(latest, |session| {
        if session.of == Of::AReviewer {
            return Ok(());
        }
        let moments = past.moments_of(&session)?;
        let mut acts = None;
        for measured in measured.values_mut() {
            let is_from_before = measured
                .began
                .is_ok_and(|began| !session.goes_on_since(began))
                && !measured.first_told.contains_key(&session.id);
            if !is_from_before {
                continue;
            }
            let matched = measured
                .guides
                .iter()
                .filter(|guide| may_come_to(&session, guide))
                .flat_map(|guide| moments.iter().filter_map(|it| it.at_if_it_calls_for(guide)))
                .min();
            let Some(matched) = matched else {
                continue;
            };
            let acts = match &mut acts {
                Some(acts) => acts,
                None => acts.insert(past.acts_of(&session)?),
            };
            let verdict = measured.verdict(&session, acts, matched);
            measured.before.add(verdict);
        }
        Ok(())
    })
}

impl<'g> Measured<'g> {
    fn by(asked: &'g Asked) -> Measured<'g> {
        Measured {
            asked,
            guides: Vec::new(),
            first_told: BTreeMap::new(),
            got_in_the_window: BTreeSet::new(),
            began: Err(HISTORY_IS_CUT),
            got: Side::default(),
            before: Side::default(),
        }
    }

    fn verdict(&self, session: &PastSession, acts: &[Act], after: Timestamp) -> Verdict {
        let is_later = |at: Option<Timestamp>| at.is_some_and(|at| at > after);
        let is_whole = session.not_read.is_none() && session.broken_lines == 0;
        let calls = || session.calls.iter().filter(|call| is_later(call.at));
        if calls().count() <= CALLS_IT_MAY_END_WITHIN {
            return if is_whole {
                Verdict::EndedWithinOneCall
            } else {
                Verdict::NotKnown
            };
        }
        let acts = || acts.iter().filter(|act| is_later(act.at));
        let ran = |command: &str| {
            acts().flat_map(|act| &act.started).any(|started| {
                let mut guides = self.guides.iter();
                guides.any(|guide| started.runs_for(guide, command))
            })
        };
        let was_seen = match self.asked {
            Asked::Followed(Sign::Command(command)) | Asked::Avoided(Avoided { command }) => {
                ran(command)
            }
            Asked::Followed(Sign::Path(glob)) => self.guides.iter().any(|guide| {
                let matches = paths::matching(guide.folder(), std::slice::from_ref(glob));
                acts()
                    .flat_map(|act| &act.changed)
                    .any(|path| matches(path))
            }),
            Asked::Followed(Sign::Check(check)) => {
                calls().any(|call| call.checks_passed.contains(check))
            }
        };
        match (self.asked, was_seen) {
            (Asked::Followed(_), true) => Verdict::Did,
            (Asked::Avoided(_), true) => Verdict::DidNot,
            (_, false) if !is_whole => Verdict::NotKnown,
            (Asked::Followed(_), false) => Verdict::DidNot,
            (Asked::Avoided(_), false) => Verdict::Did,
        }
    }

    fn effect(self) -> Effect {
        let before = self.began.is_ok().then_some(self.before);
        let comparison = before
            .as_ref()
            .and_then(|before| self.got.percent().zip(before.percent()))
            .map(|(got_percent, before_percent)| Comparison {
                got_percent,
                before_percent,
                note: NOT_THE_CAUSE,
            });
        Effect {
            asked: self.asked.clone(),
            got: self.got,
            before,
            why_no_before: self.began.err(),
            comparison,
        }
    }
}

impl Side {
    fn add(&mut self, verdict: Verdict) {
        match verdict {
            Verdict::EndedWithinOneCall => self.ended_within_one_call += 1,
            Verdict::NotKnown => self.not_known += 1,
            Verdict::Did | Verdict::DidNot => {
                self.sessions += 1;
                self.did += usize::from(verdict == Verdict::Did);
            }
        }
    }

    fn percent(&self) -> Option<usize> {
        let share = || (self.did * 200 + self.sessions) / (self.sessions * 2);
        (self.sessions >= FEWEST_TO_COMPARE).then(share)
    }

    fn left_out(&self) -> String {
        let left_out = [
            (
                self.ended_within_one_call,
                "ended within one call and is left out",
                "ended within one call and are left out",
            ),
            (
                self.not_known,
                "is not known, for want of a whole transcript",
                "are not known, for want of a whole transcript",
            ),
        ];
        left_out
            .into_iter()
            .filter(|(count, ..)| *count > 0)
            .map(|(count, one, more)| format!("; {count} {}", if count == 1 { one } else { more }))
            .collect()
    }
}

impl Effect {
    pub fn human(&self) -> Vec<String> {
        let did = match self.asked {
            Asked::Followed(_) => "did so",
            Asked::Avoided(_) => "did not run it",
        };
        let mut lines = vec![
            format!("  {}", self.asked.in_words()),
            format!(
                "    {} of {} sessions that got it {did} afterwards{}",
                self.got.did,
                self.got.sessions,
                self.got.left_out()
            ),
        ];
        lines.push(match (&self.before, self.why_no_before) {
            (Some(before), _) => format!(
                "    {} of {} sessions from before it existed, whose calls match its cue, {did} after the match{}",
                before.did,
                before.sessions,
                before.left_out()
            ),
            (None, why) => format!(
                "    sessions from before it existed are not counted: {}",
                why.unwrap_or_default()
            ),
        });
        lines.extend(match &self.comparison {
            Some(Comparison {
                got_percent,
                before_percent,
                note,
            }) => Some(format!(
                "    {got_percent}% with it, {before_percent}% before it. {note}"
            )),
            None => self.before.is_some().then(|| {
                format!("    too few sessions to compare: each side needs {FEWEST_TO_COMPARE}")
            }),
        });
        lines
    }
}

pub fn left_undone_by_many<'g>(
    measured: impl Iterator<Item = (&'g str, &'g Effect)>,
) -> Vec<LeftUndone<'g>> {
    measured
        .map(|(guide, effect)| LeftUndone {
            guide,
            did_not: effect.got.sessions - effect.got.did,
            sessions: effect.got.sessions,
        })
        .filter(|it| it.did_not >= MANY_LEFT_IT_UNDONE)
        .collect()
}

pub fn left_undone_in_words(guides: &[LeftUndone<'_>]) -> Vec<String> {
    if guides.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![format!(
        "Got and not followed by {MANY_LEFT_IT_UNDONE} sessions or more. Let a check or a guard hold the rule instead:"
    )];
    lines.extend(guides.iter().map(|it| {
        format!(
            "  {}: {} of {} sessions did not follow it",
            it.guide, it.did_not, it.sessions
        )
    }));
    lines
}
