use std::collections::HashMap;
use std::path::Path;

use jiff::Timestamp;
use serde::Serialize;
use together::{Note, Session, typed_in_codex_session};
use wf::Hand;
use wf::first_look::WorkTree;
use wf::hook::App;

use crate::command::{Maker, transcript_of};
use crate::evidence::Edited;
use crate::kept::kept_of;
use crate::make::Text;

const NOT_SEEN_TO_CHANGE_IT: &str = "it was not seen to change this file by then";
const NO_TRANSCRIPT: &str = "neither its transcript nor a recap of it is kept here";
const NOTHING_TYPED_BEFORE: &str = "no message typed before it first changed this file was seen";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub at: Timestamp,
    pub text: String,
    pub later_ones_may_be_left_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Asked {
    pub first_changed_the_file_at: Option<Timestamp>,
    pub message: Option<Message>,
    pub not_known_because: Option<String>,
}

struct Heard {
    typed: Vec<(Timestamp, String)>,
    edited: Vec<Edited>,
    first_is_apart_from_the_rest: bool,
}

pub struct Transcripts<'a> {
    hand: &'a Hand<'a, ()>,
    here: &'a WorkTree,
    notes: &'a [Note],
    text: Text,
    heard: HashMap<Session, Result<Heard, String>>,
}

impl Heard {
    fn of(session: &Session, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Heard>> {
        if session.app == App::ClaudeCode.to_string()
            && let Some(transcript) = transcript_of(session)?
        {
            let (evidence, _) = Maker::by(hand).evidence_of(&transcript, session)?;
            let typed = evidence.typed.into_iter();
            return Ok(Some(Heard {
                typed: typed.map(|typed| (typed.at, typed.text)).collect(),
                edited: evidence.edited,
                first_is_apart_from_the_rest: false,
            }));
        }
        if session.app == App::Codex.to_string()
            && let Some(typed) = typed_in_codex_session(&session.id)?
        {
            return Ok(Some(Heard {
                typed,
                edited: Vec::new(),
                first_is_apart_from_the_rest: false,
            }));
        }
        let kept = kept_of(hand.state_dir(), &session.app, &session.id)?;
        Ok(kept.map(|recap| Heard {
            first_is_apart_from_the_rest: recap.typed.left_out > 0,
            typed: recap
                .typed
                .shown
                .into_iter()
                .map(|typed| (typed.at, typed.text))
                .collect(),
            edited: Vec::new(),
        }))
    }

    fn last_before(&self, change: Timestamp) -> Option<(&(Timestamp, String), bool)> {
        let before = self.typed.iter().enumerate();
        let (nth, last) = before
            .filter(|(_, (at, _))| *at < change)
            .max_by_key(|(_, (at, _))| *at)?;
        Some((last, nth == 0 && self.first_is_apart_from_the_rest))
    }
}

impl<'a> Transcripts<'a> {
    pub fn new(hand: &'a Hand<'a, ()>, here: &'a WorkTree, notes: &'a [Note]) -> Transcripts<'a> {
        Transcripts {
            hand,
            here,
            notes,
            text: Text::near([here.folder()]),
            heard: HashMap::new(),
        }
    }

    fn hear(&mut self, session: &Session) {
        if self.heard.contains_key(session) {
            return;
        }
        let forgotten = lane::forgotten_on_request(self.hand.state_dir(), &session.id);
        let heard = match forgotten {
            Some(why) => Err(why.to_string()),
            None => match Heard::of(session, self.hand) {
                Ok(heard) => heard.ok_or_else(|| NO_TRANSCRIPT.to_owned()),
                Err(error) => Err(format!("{error:#}")),
            },
        };
        self.heard.insert(session.clone(), heard);
    }

    fn first_change(
        &self,
        session: &Session,
        path: &Path,
        until: Option<Timestamp>,
    ) -> Option<Timestamp> {
        let is_of_this_repository = |tree: &Path| {
            !tree.is_dir()
                || WorkTree::around(tree).is_none_or(|tree| tree.repository == self.here.repository)
        };
        let note = self.notes.iter().find(|note| note.session == *session);
        let noted = note.and_then(|note| note.first_change_of(path, until, is_of_this_repository));
        let trees = note.into_iter().flat_map(|note| &note.changed);
        let places: Vec<_> = trees
            .filter(|changed| changed.path == path && is_of_this_repository(&changed.work_tree))
            .map(together::Changed::file)
            .chain([self.here.folder().join(path)])
            .collect();
        let edited = match self.heard.get(session) {
            Some(Ok(heard)) => heard.edited.as_slice(),
            _ => &[],
        };
        edited
            .iter()
            .filter(|edited| places.contains(&edited.file))
            .map(|edited| edited.at)
            .filter(|at| until.is_none_or(|until| at.as_second() <= until.as_second()))
            .chain(noted)
            .min()
    }

    pub fn asked(&mut self, session: &Session, path: &Path, until: Option<Timestamp>) -> Asked {
        self.hear(session);
        let first = self.first_change(session, path, until);
        let message = match (first, self.heard.get(session)) {
            (None, _) => Err(NOT_SEEN_TO_CHANGE_IT.to_owned()),
            (_, None) => Err(NO_TRANSCRIPT.to_owned()),
            (_, Some(Err(why))) => Err(why.clone()),
            (Some(first), Some(Ok(heard))) => match heard.last_before(first) {
                Some(((at, text), later_ones_may_be_left_out)) => Ok(Message {
                    at: *at,
                    text: self.text.on_its_lines(text),
                    later_ones_may_be_left_out,
                }),
                None => Err(NOTHING_TYPED_BEFORE.to_owned()),
            },
        };
        let (message, not_known_because) = match message {
            Ok(message) => (Some(message), None),
            Err(why) => (None, Some(why)),
        };
        Asked {
            first_changed_the_file_at: first,
            message,
            not_known_because,
        }
    }
}
