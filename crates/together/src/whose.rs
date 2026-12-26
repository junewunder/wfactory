use std::collections::BTreeMap;
use std::path::Path;

use crate::calls::NotedCall;
use crate::note::{Likely, Session, Whose};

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
    pub likely: Likely,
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

pub fn was_named(calls: &[&NotedCall], session: &Session, path: &Path, when: When) -> bool {
    calls.iter().any(|call| {
        call.session == *session
            && call.only_files.is_some()
            && call.surely_did(path, when) == Some(true)
    })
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
    let surely: Vec<Session> = could
        .iter()
        .filter(|(_, did)| **did == Did::Surely)
        .map(|(session, _)| (*session).clone())
        .collect();
    could
        .into_iter()
        .map(|(session, did)| Credit {
            session: session.clone(),
            whose: match (all.len(), did) {
                (1, Did::Perhaps) => Whose::PerhapsIts,
                (1, _) => Whose::Its,
                _ => Whose::OneOf(all.clone()),
            },
            likely: match did {
                Did::ByName => Likely::Most,
                Did::Surely if did == most && surely.len() == 1 => Likely::Most,
                Did::Surely if did == most => Likely::AsMuchAs(surely.clone()),
                Did::Surely | Did::Perhaps => Likely::Less,
            },
        })
        .collect()
}
