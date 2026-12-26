use std::collections::BTreeMap;
use std::path::Path;

use crate::calls::NotedCall;
use crate::note::{Session, Whose};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    At(i64),
    GoneBy(i64),
}

impl When {
    pub fn time(self) -> i64 {
        let (When::At(at) | When::GoneBy(at)) = self;
        at
    }
}

impl NotedCall {
    fn surely_did(&self, path: &Path, when: When) -> Option<bool> {
        let another_file = self
            .only_files
            .as_ref()
            .is_some_and(|only| !only.iter().any(|file| file.0 == path));
        let at = when.time();
        if another_file || at < self.began {
            return None;
        }
        let ended_before = self.ended.is_some_and(|ended| at > ended);
        let surely_ran = self.state.surely_ran();
        match when {
            When::At(_) => (!ended_before).then_some(surely_ran),
            When::GoneBy(_) if self.only_files.is_some() => self
                .removes
                .iter()
                .any(|file| file.0 == path)
                .then_some(surely_ran && !ended_before),
            When::GoneBy(_) => match &self.gone_before {
                Some(gone) if gone.iter().any(|gone| gone.0 == path) => None,
                Some(_) => Some(surely_ran && !ended_before),
                None => Some(false),
            },
        }
    }
}

pub fn whose(calls: &[&NotedCall], path: &Path, when: When) -> Vec<(Session, Whose)> {
    among(
        calls
            .iter()
            .filter_map(|call| Some((&call.session, call.surely_did(path, when)?))),
    )
}

pub fn makers(could: &[&NotedCall], asks_for_it: fn(&NotedCall) -> bool) -> Vec<(Session, Whose)> {
    let some_ask_for_it = could.iter().any(|call| asks_for_it(call));
    among(
        could
            .iter()
            .filter(|call| asks_for_it(call) || !some_ask_for_it)
            .map(|call| (&call.session, some_ask_for_it && call.state.surely_ran())),
    )
}

fn among<'a>(each: impl Iterator<Item = (&'a Session, bool)>) -> Vec<(Session, Whose)> {
    let mut could: BTreeMap<&Session, bool> = BTreeMap::new();
    for (session, surely) in each {
        *could.entry(session).or_default() |= surely;
    }
    let all: Vec<Session> = could.keys().map(|session| (*session).clone()).collect();
    could
        .into_iter()
        .map(|(session, surely)| {
            let whose = match (all.len(), surely) {
                (1, true) => Whose::Its,
                (1, false) => Whose::PerhapsIts,
                _ => Whose::OneOf(all.clone()),
            };
            (session.clone(), whose)
        })
        .collect()
}
