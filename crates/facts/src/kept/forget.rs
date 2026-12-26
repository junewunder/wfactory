use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use jiff::Timestamp;
use lane::{Forgetting, Forgotten};
use serde::Serialize;

use super::holders::Holders;
use super::{Held, Place};
use crate::kept_facts::SESSION_FACTS;
use crate::search::SEARCH_INDEX;

const MADE_AGAIN_FROM_THE_TRANSCRIPT: &[&str] = &[SEARCH_INDEX.name, SESSION_FACTS.name];

#[derive(Debug, Clone)]
pub(crate) enum Which {
    Named(BTreeSet<String>),
    SilentSince(Timestamp),
    Every,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FromPlace {
    pub place: &'static str,
    pub sessions: usize,
    pub sessions_without_an_id: usize,
    pub bytes: u64,
}

fn bytes_counting_what_is_shared_once(held: &[Held]) -> u64 {
    let shared: BTreeMap<_, _> = held.iter().flat_map(|held| &held.shared_bytes).collect();
    let mut counted = BTreeSet::new();
    let of_one: u64 = held
        .iter()
        .filter(|held| {
            held.whole_file
                .as_ref()
                .is_none_or(|file| counted.insert(file))
        })
        .map(|held| held.bytes)
        .sum();
    of_one + shared.into_values().sum::<u64>()
}

impl FromPlace {
    pub fn of(place: &Place, held: &[Held]) -> FromPlace {
        let sessions: BTreeSet<&String> = held.iter().flat_map(|held| &held.sessions).collect();
        FromPlace {
            place: place.name,
            sessions: sessions.len(),
            sessions_without_an_id: held.iter().filter(|held| held.sessions.is_empty()).count(),
            bytes: bytes_counting_what_is_shared_once(held),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct LeftAlone {
    pub session: Option<String>,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Forgot {
    pub dry_run: bool,
    pub sessions: BTreeSet<String>,
    pub from: Vec<FromPlace>,
    pub left_alone: Vec<LeftAlone>,
}

struct Kept {
    in_places: Vec<(&'static Place, Vec<Held>)>,
    last_of: HashMap<String, Timestamp>,
    holders: Holders,
}

impl Kept {
    fn read(
        state_dir: &Path,
        places: impl Iterator<Item = &'static Place>,
    ) -> anyhow::Result<Kept> {
        let in_places = places
            .map(|place| Ok((place, (place.count)(state_dir)?)))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let mut last_of: HashMap<String, Timestamp> = HashMap::new();
        for held in in_places.iter().flat_map(|(_, held)| held) {
            let Some(last) = held.last else { continue };
            for session in &held.sessions {
                let known = last_of.entry(session.clone()).or_insert(last);
                *known = last.max(*known);
            }
        }
        Ok(Kept {
            in_places,
            last_of,
            holders: Holders::read(state_dir)?,
        })
    }

    fn last(&self, held: &Held) -> Option<Timestamp> {
        let of_its_sessions = held
            .sessions
            .iter()
            .filter_map(|session| self.last_of.get(session).copied())
            .max();
        held.last.max(of_its_sessions)
    }

    fn is_asked_for(&self, held: &Held, which: &Which, forgotten: &Forgotten) -> bool {
        held.sessions.iter().any(|session| forgotten.has(session))
            || match which {
                Which::Named(asked) => held.sessions.iter().any(|session| asked.contains(session)),
                Which::SilentSince(since) => self.last(held).is_some_and(|last| last < *since),
                Which::Every => true,
            }
    }

    fn why_not(&self, which: &Which, asked_for: &[&Held]) -> BTreeMap<String, String> {
        let mut why_not = BTreeMap::new();
        if let Which::Named(asked) = which {
            for session in asked {
                if let Some(why) = self.holders.why_session(session) {
                    why_not.insert(session.clone(), why.to_owned());
                }
            }
        }
        loop {
            let before = why_not.len();
            for held in asked_for {
                let shared = held
                    .sessions
                    .iter()
                    .find_map(|session| why_not.get(session));
                let why = self
                    .holders
                    .why(held)
                    .map(str::to_owned)
                    .or(shared.cloned());
                if let Some(why) = why {
                    for session in &held.sessions {
                        why_not
                            .entry(session.clone())
                            .or_insert_with(|| why.clone());
                    }
                }
            }
            if why_not.len() == before {
                return why_not;
            }
        }
    }
}

fn goes_unmarked(place: &Place, which: &Which) -> bool {
    matches!(which, Which::SilentSince(_)) && MADE_AGAIN_FROM_THE_TRANSCRIPT.contains(&place.name)
}

pub(crate) fn forget(
    state_dir: &Path,
    places: impl Iterator<Item = &'static Place>,
    which: &Which,
    now: Option<Timestamp>,
) -> anyhow::Result<Forgot> {
    let mut forgetting = now
        .map(|now| Ok::<_, std::io::Error>((Forgetting::begin(state_dir)?, now)))
        .transpose()?;
    let forgotten = match &forgetting {
        Some((forgetting, _)) => forgetting.forgotten().clone(),
        None => Forgotten::read(state_dir)?,
    };
    let kept = Kept::read(state_dir, places)?;
    let asked_for: Vec<&Held> = kept
        .in_places
        .iter()
        .flat_map(|(_, held)| held)
        .filter(|held| kept.is_asked_for(held, which, &forgotten))
        .collect();
    let why_not = kept.why_not(which, &asked_for);
    if let Which::Named(asked) = which
        && let Some((session, why)) = asked.iter().find_map(|asked| why_not.get_key_value(asked))
    {
        anyhow::bail!(
            "session {session} cannot be forgotten yet, and nothing was removed: {why}. Ask again once that is over"
        );
    }
    let stays = |held: &Held| {
        kept.holders.why(held).is_some()
            || held
                .sessions
                .iter()
                .any(|session| why_not.contains_key(session))
    };
    let going: Vec<(&Place, Vec<Held>)> = kept
        .in_places
        .iter()
        .map(|(place, held)| {
            let going = held
                .iter()
                .filter(|held| kept.is_asked_for(held, which, &forgotten) && !stays(held));
            (*place, going.cloned().collect())
        })
        .collect();
    let sessions: BTreeSet<String> = match which {
        Which::Named(asked) => asked.clone(),
        Which::SilentSince(_) | Which::Every => going
            .iter()
            .filter(|(place, _)| !goes_unmarked(place, which))
            .flat_map(|(_, held)| held)
            .flat_map(|held| held.sessions.iter().cloned())
            .collect(),
    };
    let without_an_id = asked_for
        .iter()
        .filter(|held| held.sessions.is_empty())
        .filter_map(|held| kept.holders.why(held))
        .map(|why| LeftAlone {
            session: None,
            why: why.to_owned(),
        });
    let forgot = Forgot {
        dry_run: forgetting.is_none(),
        from: going
            .iter()
            .map(|(place, held)| FromPlace::of(place, held))
            .collect(),
        left_alone: why_not
            .iter()
            .map(|(session, why)| LeftAlone {
                session: Some(session.clone()),
                why: why.clone(),
            })
            .chain(without_an_id)
            .collect(),
        sessions,
    };
    let Some((forgetting, now)) = &mut forgetting else {
        return Ok(forgot);
    };
    forgetting.forget(forgot.sessions.iter().map(String::as_str), *now)?;
    let forgotten = forgetting.forgotten();
    let goes_from = |place: &Place, held: &Held| {
        !stays(held)
            && if held.sessions.is_empty() || goes_unmarked(place, which) {
                kept.is_asked_for(held, which, forgotten)
            } else {
                held.sessions.iter().any(|session| forgotten.has(session))
            }
    };
    let mut unfinished = Vec::new();
    for (place, _) in &going {
        if let Err(error) = (place.remove)(state_dir, &|held| goes_from(place, held)) {
            unfinished.push(format!("{}: {error:#}", place.name));
        }
    }
    for from in forgot.from.iter().filter(|from| from.bytes > 0) {
        tracing::info!(
            name: "sessions.removed_from",
            place = from.place,
            sessions = from.sessions,
            sessions_without_an_id = from.sessions_without_an_id,
            bytes = from.bytes,
            "sessions.removed_from"
        );
    }
    if !unfinished.is_empty() {
        anyhow::bail!(
            "not everything could be removed. The same command goes on where this one stopped:\n{}",
            unfinished.join("\n")
        );
    }
    Ok(forgot)
}
