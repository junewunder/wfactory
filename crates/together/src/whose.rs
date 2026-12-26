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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Did {
    Perhaps,
    Surely,
    ByName,
}

pub struct Credit {
    pub session: Session,
    pub whose: Whose,
    pub is_likeliest: bool,
}

impl NotedCall {
    fn did(&self, path: &Path, when: When) -> Option<Did> {
        self.surely_did(path, when)
            .map(|surely| match (surely, &self.only_files) {
                (false, _) => Did::Perhaps,
                (true, None) => Did::Surely,
                (true, Some(_)) => Did::ByName,
            })
    }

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

pub fn whose(calls: &[&NotedCall], path: &Path, when: When) -> Vec<Credit> {
    let mut could: BTreeMap<&Session, Did> = BTreeMap::new();
    for call in calls {
        if let Some(did) = call.did(path, when) {
            let most = could.entry(&call.session).or_insert(did);
            *most = did.max(*most);
        }
    }
    let all: Vec<Session> = could.keys().map(|session| (*session).clone()).collect();
    let most = could.values().copied().max().unwrap_or(Did::Perhaps);
    let with_the_most = could.values().filter(|did| **did == most).count();
    could
        .into_iter()
        .map(|(session, did)| Credit {
            session: session.clone(),
            whose: match (all.len(), did) {
                (1, Did::Perhaps) => Whose::PerhapsIts,
                (1, _) => Whose::Its,
                _ => Whose::OneOf(all.clone()),
            },
            is_likeliest: match did {
                Did::Perhaps => false,
                Did::Surely => did == most && with_the_most == 1,
                Did::ByName => true,
            },
        })
        .collect()
}
