mod advice;
mod effect;
mod fired;
mod followed;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use wf::Hand;
use wf::guard::{CheckoutsThen, Guard};
use wf::report::nearest_rank;

use self::effect::{Judge, ScriptsWritten};
pub(crate) use self::fired::Answered;
use self::fired::{Fired, Heard};
use self::followed::{After, Settled, call_it_fired_on};
pub(crate) use self::followed::{CALLS_LOOKED_AT, Then};
use crate::past::{PastSession, Transcripts};

pub(crate) const MANY_SESSIONS: usize = 5;

#[derive(Debug, Serialize)]
pub(crate) struct Followed {
    pub calls: usize,
    pub then: BTreeMap<Then, usize>,
    pub median_calls_until_back: Option<u64>,
    pub median_seconds_until_back: Option<u64>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Quiet {
    pub calls: usize,
    pub median_ms: Option<u64>,
}

#[derive(Debug, Serialize)]
pub(crate) struct OfAGuard {
    pub guard: String,
    pub declared: bool,
    pub sessions_watched: Option<usize>,
    pub sessions_fired_in: usize,
    pub sessions_fired_in_once: usize,
    pub sessions_fired_in_twice_or_more: usize,
    pub teach_earlier: bool,
    pub calls_only_watched: usize,
    pub calls_of_no_known_session: usize,
    pub by_answer: BTreeMap<Answered, Followed>,
    pub hook_when_it_did_not_fire: Quiet,
}

#[derive(Default)]
struct Tally {
    fired: BTreeMap<String, usize>,
    settled: BTreeMap<Answered, Vec<Settled>>,
    quiet: Vec<SignedDuration>,
    of_no_known_session: usize,
}

struct Measured<'g> {
    guards: BTreeMap<&'g str, &'g Guard>,
    checkouts: CheckoutsThen,
    tallies: BTreeMap<String, Tally>,
}

fn median(figures: impl Iterator<Item = u128>) -> Option<u64> {
    let mut figures: Vec<f64> = figures.map(|figure| figure as f64).collect();
    figures.sort_by(f64::total_cmp);
    (!figures.is_empty()).then(|| nearest_rank(&figures, 0.5) as u64)
}

impl Tally {
    fn add(&mut self, fired: &Fired, settled: Settled) {
        if fired.answered != Answered::OnlyWatched {
            let Some(session) = &fired.session else {
                self.of_no_known_session += 1;
                return;
            };
            *self.fired.entry(session.clone()).or_default() += 1;
        }
        self.settled
            .entry(fired.answered)
            .or_default()
            .push(settled);
    }

    fn of_the_guard(mut self, guard: String, watched: Option<usize>) -> OfAGuard {
        let only_watched = self.settled.remove(&Answered::OnlyWatched);
        let once = self.fired.values().filter(|times| **times == 1).count();
        let twice_or_more = self.fired.len() - once;
        let quiet = self
            .quiet
            .iter()
            .map(|took| took.unsigned_abs().as_millis());
        OfAGuard {
            guard,
            declared: watched.is_some(),
            sessions_watched: watched,
            sessions_fired_in: self.fired.len(),
            sessions_fired_in_once: once,
            sessions_fired_in_twice_or_more: twice_or_more,
            teach_earlier: once >= MANY_SESSIONS && once > twice_or_more,
            calls_only_watched: only_watched.map_or(0, |calls| calls.len()),
            calls_of_no_known_session: self.of_no_known_session,
            hook_when_it_did_not_fire: Quiet {
                calls: self.quiet.len(),
                median_ms: median(quiet),
            },
            by_answer: self
                .settled
                .into_iter()
                .map(|(answered, settled)| (answered, Followed::of(answered, &settled)))
                .collect(),
        }
    }
}

impl Followed {
    fn of(answered: Answered, settled: &[Settled]) -> Followed {
        let count = |then| settled.iter().filter(|it| it.then == then).count();
        let back = || {
            settled
                .iter()
                .filter(|_| answered == Answered::Refused)
                .filter_map(|settled| settled.back)
        };
        Followed {
            calls: settled.len(),
            then: Then::ALL.map(|then| (then, count(then))).into(),
            median_calls_until_back: median(back().map(|back| u128::from(back.calls))),
            median_seconds_until_back: median(
                back().map(|back| u128::from(back.took.unsigned_abs().as_secs())),
            ),
        }
    }
}

impl Measured<'_> {
    fn add(&mut self, session: &PastSession, fired: &[&Fired], watching: &[&str]) {
        let to_hide = lane::to_hide_in_the_log();
        let mut on_calls: BTreeMap<&str, BTreeMap<usize, &Fired>> = BTreeMap::new();
        let mut on_no_call_found = Vec::new();
        let scripts = if fired.is_empty() {
            ScriptsWritten::default()
        } else {
            ScriptsWritten::by(&session.calls)
        };
        for fired in fired {
            let hide = |words: &str| to_hide.hide_in_a_call(words);
            match call_it_fired_on(fired, &session.calls, &scripts, hide) {
                Some(at) => {
                    let on = on_calls.entry(fired.guard.as_str()).or_default();
                    on.entry(at)
                        .and_modify(|known| {
                            if fired.answered < known.answered {
                                *known = fired;
                            }
                        })
                        .or_insert(fired);
                }
                None => on_no_call_found.push(*fired),
            }
        }
        for fired in on_no_call_found {
            self.tally(&fired.guard).add(fired, Settled::NOT_KNOWN);
        }
        if !on_calls.is_empty() {
            for (guard, on) in &on_calls {
                let mut settled = Vec::new();
                let judge = Judge {
                    guard: self.guards.get(guard).copied(),
                    checkouts: &self.checkouts,
                };
                for (at, fired) in on {
                    let after = After {
                        calls: &session.calls,
                        at: *at,
                        scripts: &scripts,
                        judge: &judge,
                    };
                    let answered = |at| on.get(&at).map(|fired| fired.answered);
                    settled.push((*fired, after.settled(fired, answered)));
                }
                let tally = self.tally(guard);
                for (fired, settled) in settled {
                    tally.add(fired, settled);
                }
            }
        }
        for guard in watching {
            let on = on_calls.get(guard);
            let quiet = session
                .calls
                .iter()
                .enumerate()
                .filter(|(at, _)| on.is_none_or(|on| !on.contains_key(at)))
                .filter_map(|(_, call)| call.wfs_hook_took);
            self.tally(guard).quiet.extend(quiet);
        }
    }

    fn tally(&mut self, guard: &str) -> &mut Tally {
        self.tallies.entry(guard.to_owned()).or_default()
    }
}

pub(crate) fn since(
    hand: &Hand<'_, ()>,
    folders: &[PathBuf],
    since: Timestamp,
) -> anyhow::Result<Vec<OfAGuard>> {
    let transcripts = Transcripts::find_also_in(hand, folders)?;
    let mut heard = Heard::since(hand.state_dir(), since, transcripts.that_wf_started())?;
    heard
        .sessions
        .retain(|session, _| !transcripts.forgotten(session));
    heard.fired.retain(|fired| {
        let session = fired.session.as_ref();
        session.is_none_or(|session| heard.sessions.contains_key(session))
    });
    let guards: BTreeMap<&str, &Guard> = hand
        .guards()
        .iter()
        .rev()
        .map(|guard| (guard.name.as_str(), guard))
        .collect();
    let watched: BTreeMap<&str, BTreeSet<&str>> = guards
        .keys()
        .map(|guard| {
            let from = heard.in_a_pack_since.get(*guard);
            let sessions = heard.sessions.iter();
            let watched = sessions.filter(|(_, last)| from.is_none_or(|from| *last >= from));
            (
                *guard,
                watched.map(|(session, _)| session.as_str()).collect(),
            )
        })
        .collect();
    let mut by_session: BTreeMap<&str, Vec<&Fired>> = BTreeMap::new();
    let mut of_no_known_session = Vec::new();
    for fired in &heard.fired {
        match &fired.session {
            Some(session) => by_session.entry(session).or_default().push(fired),
            None => of_no_known_session.push(fired),
        }
    }
    let mut measured = Measured {
        checkouts: transcripts.recorded_checkouts(),
        guards,
        tallies: BTreeMap::new(),
    };
    for guard in watched.keys() {
        measured.tally(guard);
    }
    let wanted = heard.sessions.keys().map(String::as_str).collect();
    transcripts.each_of(&wanted, |session| {
        let watching: Vec<&str> = watched
            .iter()
            .filter(|(_, sessions)| sessions.contains(session.id.as_str()))
            .map(|(guard, _)| *guard)
            .collect();
        let fired = by_session.remove(session.id.as_str()).unwrap_or_default();
        measured.add(&session, &fired, &watching);
        Ok(())
    })?;
    let without_a_transcript = by_session.into_values().flatten();
    for fired in without_a_transcript.chain(of_no_known_session) {
        measured.tally(&fired.guard).add(fired, Settled::NOT_KNOWN);
    }
    let mut guards: Vec<OfAGuard> = measured
        .tallies
        .into_iter()
        .map(|(guard, tally)| {
            let watched = watched.get(guard.as_str()).map(BTreeSet::len);
            tally.of_the_guard(guard, watched)
        })
        .collect();
    guards.sort_by_key(|guard| std::cmp::Reverse(guard.sessions_fired_in));
    Ok(guards)
}
