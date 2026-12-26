use std::collections::BTreeMap;
use std::path::Path;

use machines::agent_call::State;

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
pub enum How {
    ByACommandLeftRunning,
    InDoubt,
    ByACallThatRan,
    ByEditingIt,
}

#[derive(Debug, Default)]
pub struct Could(BTreeMap<Session, How>);

impl NotedCall {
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
