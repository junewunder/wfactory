mod first_request;
mod whose;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use serde::Serialize;

use self::first_request::{FirstRequest, first_request};
use self::whose::Piece;
pub use self::whose::{Owner, Part, Places};
use crate::sessions::Sessions;

const TENTHS_OF_A_BYTE_IN_A_TOKEN: u64 = 28;

pub fn about_tokens(bytes: u64) -> u64 {
    bytes.saturating_mul(10) / TENTHS_OF_A_BYTE_IN_A_TOKEN
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PartSize {
    pub part: Part,
    pub average_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Share {
    pub owner: Owner,
    pub average_bytes: u64,
    pub about_tokens: u64,
    pub parts: Vec<PartSize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub part: Part,
    pub name: String,
    pub sessions: u64,
    pub average_bytes_where_loaded: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Started {
    pub sessions: u64,
    pub sessions_without_a_total: u64,
    pub median_tokens: Option<u64>,
    pub average_tokens: Option<u64>,
    pub shares: Vec<Share>,
    pub first_message_average_bytes: u64,
    pub not_explained_average_tokens: u64,
    pub pieces_of_the_repository: Vec<Named>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Moved {
    pub now: Started,
    pub before: Started,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Starts {
    pub since: Timestamp,
    pub before_since: Timestamp,
    pub sessions: Moved,
    pub subagents: Moved,
    pub go_on_from_another_session: u64,
    pub codex_sessions_not_read: usize,
    pub left_out_on_request: usize,
}

struct Sized {
    tokens: Option<u64>,
    pieces: Vec<(Option<Piece>, u64)>,
}

#[derive(Default)]
struct InPeriods {
    now: Vec<Sized>,
    before: Vec<Sized>,
}

fn median(mut of: Vec<u64>) -> Option<u64> {
    of.sort_unstable();
    let upper = of.get(of.len() / 2)?;
    let lower = of.get(of.len().checked_sub(1)? / 2)?;
    Some(lower.midpoint(*upper))
}

impl Sized {
    fn explained(&self) -> u64 {
        about_tokens(self.pieces.iter().map(|(_, bytes)| bytes).sum())
    }
}

fn named(pieces: &[(&Piece, u64)]) -> Vec<Named> {
    let mut each: BTreeMap<&Piece, (u64, u64)> = BTreeMap::new();
    for (piece, bytes) in pieces {
        if piece.owner == Owner::Repository {
            let (sessions, sum) = each.entry(piece).or_default();
            *sessions += 1;
            *sum += bytes;
        }
    }
    let mut each: Vec<_> = each.into_iter().collect();
    each.sort_by_key(|(_, (_, sum))| std::cmp::Reverse(*sum));
    each.into_iter()
        .map(|(piece, (sessions, sum))| Named {
            part: piece.part,
            name: piece.name.clone(),
            sessions,
            average_bytes_where_loaded: sum / sessions,
        })
        .collect()
}

impl Started {
    fn of(all: &[Sized]) -> Started {
        let known: Vec<(&Sized, u64)> = all
            .iter()
            .filter_map(|session| Some((session, session.tokens?)))
            .collect();
        let count = known.len() as u64;
        let average = |sum: u64| sum.checked_div(count).unwrap_or_default();
        let pieces: Vec<(&Piece, u64)> = known
            .iter()
            .flat_map(|(session, _)| &session.pieces)
            .filter_map(|(piece, bytes)| Some((piece.as_ref()?, *bytes)))
            .collect();
        let shares = Owner::ALL.map(|owner| {
            let mut parts: BTreeMap<Part, u64> = BTreeMap::new();
            for (piece, bytes) in pieces.iter().filter(|(piece, _)| piece.owner == owner) {
                *parts.entry(piece.part).or_default() += bytes;
            }
            let average_bytes = average(parts.values().sum());
            let mut parts: Vec<PartSize> = parts
                .into_iter()
                .map(|(part, sum)| PartSize {
                    part,
                    average_bytes: average(sum),
                })
                .collect();
            parts.sort_by_key(|part| std::cmp::Reverse(part.average_bytes));
            Share {
                owner,
                average_bytes,
                about_tokens: about_tokens(average_bytes),
                parts,
            }
        });
        let of_no_owner = known
            .iter()
            .flat_map(|(session, _)| &session.pieces)
            .filter(|(piece, _)| piece.is_none())
            .map(|(_, bytes)| bytes);
        let not_explained = known
            .iter()
            .map(|(session, tokens)| tokens.saturating_sub(session.explained()));
        Started {
            sessions: all.len() as u64,
            sessions_without_a_total: all.len() as u64 - count,
            median_tokens: median(known.iter().map(|(_, tokens)| *tokens).collect()),
            average_tokens: known
                .iter()
                .map(|(_, tokens)| *tokens)
                .sum::<u64>()
                .checked_div(count),
            shares: shares.into(),
            first_message_average_bytes: average(of_no_owner.sum()),
            not_explained_average_tokens: average(not_explained.sum()),
            pieces_of_the_repository: named(&pieces),
        }
    }

    pub fn share_of(&self, owner: Owner) -> u64 {
        self.shares
            .iter()
            .find(|share| share.owner == owner)
            .map_or(0, |share| share.about_tokens)
    }
}

impl InPeriods {
    fn add(&mut self, first: FirstRequest, since: Timestamp, places: &Places) {
        let folder = first.folder.as_deref();
        let sized = Sized {
            tokens: first.tokens,
            pieces: first
                .loaded
                .iter()
                .map(|loaded| (places.piece(folder, &loaded.what), loaded.bytes))
                .collect(),
        };
        match first.at >= since {
            true => self.now.push(sized),
            false => self.before.push(sized),
        }
    }

    fn moved(&self) -> Moved {
        Moved {
            now: Started::of(&self.now),
            before: Started::of(&self.before),
        }
    }
}

fn first_request_in(path: &Path, of_a_subagent: bool) -> anyhow::Result<Option<FirstRequest>> {
    File::open(path)
        .and_then(|file| first_request(BufReader::new(file), of_a_subagent))
        .with_context(|| format!("cannot read the transcript {}", path.display()))
}

impl Starts {
    pub fn of(
        sessions: &Sessions,
        places: &Places,
        [before_since, since]: [Timestamp; 2],
    ) -> anyhow::Result<Starts> {
        let mut opened = InPeriods::default();
        let mut subagents = InPeriods::default();
        let mut go_on_from_another_session = 0;
        for found in sessions.opened(Some(before_since))? {
            for path in found.files() {
                let of_a_subagent = path != found.own;
                let Some(first) =
                    first_request_in(path, of_a_subagent)?.filter(|first| first.at >= before_since)
                else {
                    continue;
                };
                match (of_a_subagent, first.goes_on_from_another) {
                    (true, _) => subagents.add(first, since, places),
                    (false, false) => opened.add(first, since, places),
                    (false, true) => {
                        go_on_from_another_session += u64::from(first.at >= since);
                    }
                }
            }
        }
        Ok(Starts {
            since,
            before_since,
            sessions: opened.moved(),
            subagents: subagents.moved(),
            go_on_from_another_session,
            codex_sessions_not_read: sessions.opened_in_codex(Some(since))?.len(),
            left_out_on_request: sessions.opened_left_out_on_request(),
        })
    }
}
