use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use crate::content::hex_of;

pub const FIRST_BATCH: usize = 32;
const A_BATCH_TAKES: Duration = Duration::from_secs(20);
const GROWS_AT_MOST: u32 = 4;
const ITEM_ENCODING: &str = "wf item 1\n";

#[doc = "What came of asking for the result of each item."]
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct Each<T> {
    #[doc = "One result for each item, in the order of the items."]
    pub results: Vec<T>,
    #[doc = "How many different items had no kept result, so that it was made now."]
    pub made: usize,
    #[doc = "Why some of what was made is not kept, and is made again next time."]
    pub not_kept: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Turn {
    Yours,
    ThereIsMore,
    NotKept(String),
}

pub trait Shelf {
    type Error;

    fn read(&mut self, wanted: &[String]) -> Result<BTreeMap<String, String>, Self::Error>;
    fn claim(&mut self, wait: bool) -> Result<Turn, Self::Error>;
    fn keep(&mut self, made: BTreeMap<String, String>) -> Result<Option<String>, Self::Error>;
}

#[derive(Debug, thiserror::Error)]
pub enum Problem {
    #[error("cannot write an item as JSON, which its key is made from: {0}")]
    Item(#[source] serde_json::Error),
    #[error(
        "cannot read an item back from the JSON its key is made from, and only what is in that JSON reaches the code that makes its result: {0}"
    )]
    ItemBack(#[source] serde_json::Error),
    #[error("cannot write a result as JSON to keep it: {0}")]
    Result(#[source] serde_json::Error),
    #[error("cannot read a result back from the JSON it is kept as: {0}")]
    ResultBack(#[source] serde_json::Error),
    #[error(
        "{asked} items were given to be made and {made} results came back: give one result for each item, in their order"
    )]
    Count { asked: usize, made: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AFew {
    AreMade,
    WaitForAnother,
}

#[derive(Debug)]
pub enum Failed<S, E> {
    Shelf(S),
    Problem(Problem),
    Make(E),
}

struct Wanted {
    json: String,
    at: Vec<usize>,
}

fn key_of(json: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(ITEM_ENCODING.as_bytes());
    hasher.update(json.as_bytes());
    hex_of(&hasher.finalize())
}

#[expect(
    clippy::disallowed_methods,
    reason = "how long a batch took decides only how many items the next one has"
)]
fn now() -> Instant {
    Instant::now()
}

fn next_batch(batch: usize, took: Duration) -> usize {
    let grows = A_BATCH_TAKES.as_millis() / took.as_millis().max(1);
    match u32::try_from(grows) {
        Ok(0) => (batch / 2).max(1),
        Ok(grows) => batch.saturating_mul(grows.min(GROWS_AT_MOST) as usize),
        Err(_) => batch.saturating_mul(GROWS_AT_MOST as usize),
    }
}

struct Filled<T> {
    results: Vec<Option<T>>,
}

impl<T: DeserializeOwned> Filled<T> {
    fn put(&mut self, wanted: &Wanted, json: &str) -> Result<(), serde_json::Error> {
        for at in &wanted.at {
            let result = serde_json::from_str(json)?;
            if let Some(place) = self.results.get_mut(*at) {
                *place = Some(result);
            }
        }
        Ok(())
    }
}

pub fn each<S, I, T, E>(
    shelf: &mut S,
    items: &[I],
    a_few: AFew,
    mut make: impl FnMut(Vec<I>) -> Result<Vec<T>, E>,
) -> Result<Each<T>, Failed<S::Error, E>>
where
    S: Shelf,
    I: Serialize + DeserializeOwned,
    T: Serialize + DeserializeOwned,
{
    let problem = Failed::Problem;
    let mut missing: BTreeMap<String, Wanted> = BTreeMap::new();
    for (at, item) in items.iter().enumerate() {
        let json = serde_json::to_string(item).map_err(|e| problem(Problem::Item(e)))?;
        missing
            .entry(key_of(&json))
            .or_insert_with(|| Wanted {
                json,
                at: Vec::new(),
            })
            .at
            .push(at);
    }
    let mut filled = Filled {
        results: items.iter().map(|_| None).collect(),
    };
    let (mut made, mut not_kept, mut batch) = (0, None, FIRST_BATCH);
    while !missing.is_empty() {
        if not_kept.is_none() {
            let wanted: Vec<String> = missing.keys().cloned().collect();
            for (key, json) in shelf.read(&wanted).map_err(Failed::Shelf)? {
                let Some(wanted) = missing.get(&key) else {
                    continue;
                };
                if filled.put(wanted, &json).is_ok() {
                    missing.remove(&key);
                }
            }
            if missing.is_empty() {
                break;
            }
            match shelf
                .claim(a_few == AFew::WaitForAnother || missing.len() > FIRST_BATCH)
                .map_err(Failed::Shelf)?
            {
                Turn::ThereIsMore => continue,
                Turn::Yours => {}
                Turn::NotKept(why) => not_kept = Some(why),
            }
        }
        let mut now_made: Vec<(&String, &Wanted)> = missing.iter().collect();
        now_made.sort_by_key(|(_, wanted)| wanted.at.first());
        if not_kept.is_none() {
            now_made.truncate(batch);
        }
        let asked = now_made
            .iter()
            .map(|(_, wanted)| serde_json::from_str(&wanted.json))
            .collect::<Result<Vec<I>, _>>()
            .map_err(|e| problem(Problem::ItemBack(e)))?;
        let started = now();
        let results = make(asked).map_err(Failed::Make)?;
        batch = next_batch(batch, started.elapsed());
        if results.len() != now_made.len() {
            return Err(problem(Problem::Count {
                asked: now_made.len(),
                made: results.len(),
            }));
        }
        made += results.len();
        let mut kept = BTreeMap::new();
        for ((key, wanted), result) in now_made.into_iter().zip(&results) {
            let json = serde_json::to_string(result).map_err(|e| problem(Problem::Result(e)))?;
            filled
                .put(wanted, &json)
                .map_err(|e| problem(Problem::ResultBack(e)))?;
            kept.insert(key.clone(), json);
        }
        missing.retain(|key, _| !kept.contains_key(key));
        if not_kept.is_none() {
            not_kept = shelf.keep(kept).map_err(Failed::Shelf)?;
        }
    }
    Ok(Each {
        results: filled.results.into_iter().flatten().collect(),
        made,
        not_kept,
    })
}

#[cfg(test)]
mod tests;
