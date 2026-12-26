use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use machines::agent_call::State;

use crate::calls::NotedCall;
use crate::git::Commit;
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
pub enum How {
    ByACommandLeftRunning,
    InDoubt,
    ByACallThatRan,
    ByEditingIt,
}

#[derive(Debug, Default)]
pub struct Could(BTreeMap<Session, How>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Did {
    Perhaps,
    Surely,
    ByName,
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
        self.could_have(path, when)
            .map(|how| how >= How::ByACallThatRan)
    }

    fn could_have(&self, path: &Path, when: When) -> Option<How> {
        let another_file = self
            .only_files
            .as_ref()
            .is_some_and(|only| !only.iter().any(|file| file.0 == path));
        let at = when.time();
        if another_file || at < self.began {
            return None;
        }
        let ended_before = self.ended.is_some_and(|ended| at > ended);
        let how = match self.state {
            State::Answered if self.only_files.is_some() => How::ByEditingIt,
            State::LeftRunning => How::ByACommandLeftRunning,
            state if state.surely_ran() => How::ByACallThatRan,
            _ => How::InDoubt,
        };
        let unless_it_had_ended = if ended_before { How::InDoubt } else { how };
        match when {
            When::At(_) => (!ended_before).then_some(how),
            When::GoneBy(_) if self.only_files.is_some() => self
                .removes
                .iter()
                .any(|file| file.0 == path)
                .then_some(unless_it_had_ended),
            When::GoneBy(_) => match &self.gone_before {
                Some(gone) if gone.iter().any(|gone| gone.0 == path) => None,
                Some(_) => Some(unless_it_had_ended),
                None => Some(how.min(How::InDoubt)),
            },
        }
    }
}

pub fn whose_commit(calls: &[&NotedCall], commit: &Commit) -> Vec<(Session, Whose)> {
    let mut could = Could::default();
    for call in calls {
        if call.only_files.is_none() && call.ran_in_the_second_of(commit.at) {
            could.add(&call.session, How::by_a_call(call.state.surely_ran()));
        }
    }
    could.whose()
}

pub fn makers(
    calls: &[&NotedCall],
    asks_for_it: impl Fn(&NotedCall) -> bool,
) -> Vec<(Session, Whose)> {
    let some_ask_for_it = calls.iter().any(|call| asks_for_it(call));
    let mut could = Could::default();
    for call in calls {
        if asks_for_it(call) || !some_ask_for_it {
            let surely = some_ask_for_it && call.state.surely_ran();
            could.add(&call.session, How::by_a_call(surely));
        }
    }
    could.whose()
}

pub fn makers_among(
    calls: &[&NotedCall],
    sessions: &BTreeSet<&Session>,
    asks_for_it: impl Fn(&NotedCall) -> bool,
) -> Vec<(Session, Whose)> {
    let mut could = Could::default();
    for call in calls {
        if sessions.contains(&call.session) {
            let surely = asks_for_it(call) && call.state.surely_ran();
            could.add(&call.session, How::by_a_call(surely));
        }
    }
    could.whose()
}

impl How {
    fn by_a_call(surely: bool) -> How {
        if surely {
            How::ByACallThatRan
        } else {
            How::InDoubt
        }
    }
}

impl Could {
    pub fn have_changed(calls: &[&NotedCall], path: &Path, when: When) -> Could {
        let mut could = Could::default();
        for call in calls {
            if let Some(how) = call.could_have(path, when) {
                could.add(&call.session, how);
            }
        }
        could
    }

    pub fn add(&mut self, session: &Session, how: How) {
        self.0
            .entry(session.clone())
            .and_modify(|known| *known = how.max(*known))
            .or_insert(how);
    }

    pub fn has(&self, session: &Session) -> bool {
        self.0.contains_key(session)
    }

    pub fn most_likely(&self) -> Option<&Session> {
        let (session, how) = self.0.iter().max_by_key(|(_, how)| **how)?;
        let mut others = self.0.iter().filter(|(other, _)| *other != session);
        let stands_out = match how {
            How::ByEditingIt => others.all(|(_, other)| other < how),
            How::ByACallThatRan => others.all(|(_, other)| *other == How::ByACommandLeftRunning),
            How::InDoubt | How::ByACommandLeftRunning => false,
        };
        stands_out.then_some(session)
    }

    pub fn whose(&self) -> Vec<(Session, Whose)> {
        let all: Vec<Session> = self.0.keys().cloned().collect();
        self.0
            .iter()
            .map(|(session, how)| {
                let whose = match (all.len(), how) {
                    (1, How::ByEditingIt | How::ByACallThatRan) => Whose::Its,
                    (1, _) => Whose::PerhapsIts,
                    _ => Whose::OneOf(all.clone()),
                };
                (session.clone(), whose)
            })
            .collect()
    }
}

pub fn was_named(calls: &[&NotedCall], session: &Session, path: &Path, when: When) -> bool {
    calls.iter().any(|call| {
        call.session == *session
            && call.only_files.is_some()
            && call.surely_did(path, when) == Some(true)
    })
}

pub fn how_likely(calls: &[&NotedCall], path: &Path, when: When) -> BTreeMap<Session, Likely> {
    let mut could: BTreeMap<&Session, Did> = BTreeMap::new();
    for call in calls {
        if let Some(did) = call.did(path, when) {
            let most = could.entry(&call.session).or_insert(did);
            *most = did.max(*most);
        }
    }
    let most = could.values().copied().max().unwrap_or(Did::Perhaps);
    let surely: Vec<Session> = could
        .iter()
        .filter(|(_, did)| **did == Did::Surely)
        .map(|(session, _)| (*session).clone())
        .collect();
    could
        .into_iter()
        .map(|(session, did)| {
            let likely = match did {
                Did::ByName => Likely::Most,
                Did::Surely if did == most && surely.len() == 1 => Likely::Most,
                Did::Surely if did == most => Likely::AsMuchAs(surely.clone()),
                Did::Surely | Did::Perhaps => Likely::Less,
            };
            (session.clone(), likely)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use wf::hook::App;

    use super::{Could, How};
    use crate::note::Session;

    #[test]
    fn one_session_stands_out_by_an_edit_or_beside_commands_only_left_running() {
        let [one, two] = ["one", "two"].map(|id| Session::new(App::ClaudeCode, id));
        let stands_out = |ones, twos| {
            let mut could = Could::default();
            could.add(&one, ones);
            could.add(&two, twos);
            could.most_likely() == Some(&one)
        };
        assert!(stands_out(How::ByEditingIt, How::ByACallThatRan));
        assert!(stands_out(How::ByACallThatRan, How::ByACommandLeftRunning));
        assert!(!stands_out(How::ByEditingIt, How::ByEditingIt));
        assert!(!stands_out(How::ByACallThatRan, How::ByACallThatRan));
        assert!(!stands_out(How::ByACallThatRan, How::InDoubt));
        assert!(!stands_out(How::InDoubt, How::ByACommandLeftRunning));
    }
}
