use std::collections::BTreeMap;
use std::path::Path;

use crate::calls::NotedCall;
use crate::git::Commit;
use crate::note::{Session, Whose};
use crate::on_disk::NANOS_IN_A_SECOND;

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

fn made_within(call: &NotedCall, commit: &Commit) -> bool {
    let second = commit.at.as_second();
    call.only_files.is_none()
        && second >= call.began.div_euclid(NANOS_IN_A_SECOND)
        && call
            .ended
            .is_none_or(|ended| second <= ended.div_euclid(NANOS_IN_A_SECOND))
}

pub fn whose_commit(calls: &[&NotedCall], commit: &Commit) -> Vec<(Session, Whose)> {
    let mut could: BTreeMap<&Session, bool> = BTreeMap::new();
    for call in calls.iter().filter(|call| made_within(call, commit)) {
        *could.entry(&call.session).or_default() |= call.state.surely_ran();
    }
    among(could)
}

pub fn whose(calls: &[&NotedCall], path: &Path, when: When) -> Vec<(Session, Whose)> {
    let mut could: BTreeMap<&Session, bool> = BTreeMap::new();
    for call in calls {
        if let Some(surely) = call.surely_did(path, when) {
            *could.entry(&call.session).or_default() |= surely;
        }
    }
    among(could)
}

fn among(could: BTreeMap<&Session, bool>) -> Vec<(Session, Whose)> {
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
