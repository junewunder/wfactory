use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context;
use jiff::Timestamp;
use lane::{SessionIds, T3_CLAUDE_DRIVER, ThreadSession};
use machines::opened_session::State;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use store::Store;
use together::{Session, typed_in};
use tracker::OpenedSession;
use wf::first_look::WorkTree;
use wf::hook::{Answer, App, Event, Handler, StateDir};
use wf::{Factory, Hand};

use crate::command::{Maker, SESSIONS, SHOW};
use crate::kept::{Told, kept_of};
use crate::mentions::{Mention, in_a_launched_chat, mentions_in};
use crate::recap::{Made, Recap, counted, cut_to};

pub const POINTED_AT: &str = "recaps of named sessions";
pub const LONGEST_TOLD: usize = 6000;
const MOST_TOLD: usize = 10;
const FIFTHS_OF_THE_TIME_LEFT_FOR_MAKING: u32 = 3;
const NOT_IN_TIME: &str = "Its recap could not be made in time for this message.";
const LONGEST_FOLDER: usize = 160;
const LINES_THAT_NAME_THE_SESSION: usize = 1;
const INTRODUCTION: &str = "This message names earlier sessions. Each recap below is taken from what happened in that session. What a person typed there was asked of that session, not of this one.";

pub fn register_pointed_at(factory: Factory) -> Factory {
    factory.on_hook_where(
        POINTED_AT,
        is_concerned_by,
        Handler::WithoutStore(tell_of_named_sessions),
    )
}

fn is_concerned_by(event: &Event, _: &StateDir) -> bool {
    typed_in(event).is_some_and(|prompt| !mentions_in(prompt).is_empty())
}

struct Chat {
    id: String,
    earlier: usize,
    is_this_one: bool,
}

struct Pointed {
    session: ThreadSession,
    chat: Option<Chat>,
    by_hand: bool,
}

enum Found {
    Made(Box<Recap>),
    ToMake(PathBuf),
    NoRecap(String),
}

impl Found {
    fn digest(&self) -> anyhow::Result<String> {
        match self {
            Found::Made(recap) => digest_of_recap(recap),
            Found::ToMake(_) => Ok(digest_of(NOT_IN_TIME.as_bytes())),
            Found::NoRecap(why) => Ok(digest_of(why.as_bytes())),
        }
    }

    fn is_news(&self, about: &str, told: &Told) -> anyhow::Result<bool> {
        Ok(match self {
            Found::ToMake(_) => !told.knows_of(about),
            Found::Made(_) | Found::NoRecap(_) => told.is_new(about, &self.digest()?),
        })
    }
}

pub enum PointsAt {
    ThisSession,
    Session {
        session: String,
        asked: Option<String>,
    },
    NotShown {
        session: String,
        why: String,
    },
}

struct Making {
    maker: Maker,
    began: Instant,
    given: Duration,
}

struct Block {
    session: String,
    digest: String,
    head: String,
    recap: Option<Box<Recap>>,
    command: Option<String>,
}

struct Known<'a> {
    state_dir: &'a Path,
    store: Option<Store>,
    transcripts: HashMap<String, PathBuf>,
    chats: HashMap<String, Vec<ThreadSession>>,
    repository: Option<String>,
}

#[derive(Deserialize)]
struct RanIn {
    cwd: Option<PathBuf>,
}

fn tell_of_named_sessions(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let Some(prompt) = typed_in(event) else {
        return Ok(Answer::Nothing);
    };
    let making = Making::within_the_time_of(hand);
    let mentions = mentions_in(prompt);
    let known = Known::about(&mentions, &event.folder, hand)?;
    let mut told = Told::to(hand.state_dir(), Session::new(event.app, &event.session))
        .unwrap_or_else(|error| {
            tracing::warn!(name: "recap.told_unread", error = format!("{error:#}"), "recap.told_unread");
            Told::nothing_to(Session::new(event.app, &event.session))
        });
    let mut waiting = Vec::new();
    for pointed in known.pointed_at(&mentions, &event.session)? {
        let Some(found) = known.look_at(&pointed)? else {
            continue;
        };
        let may_be_news = matches!(found, Found::ToMake(_));
        if may_be_news || found.is_news(&pointed.session.id, &told)? {
            waiting.push((pointed, found));
        }
    }
    let mut blocks = Vec::new();
    while blocks.len() < MOST_TOLD && !waiting.is_empty() {
        let room = MOST_TOLD - blocks.len();
        let next = waiting.drain(..room.min(waiting.len())).collect();
        for (pointed, found) in making.made_in_time(next) {
            if found.is_news(&pointed.session.id, &told)? {
                blocks.push(known.block(&pointed, found)?);
            }
        }
    }
    if blocks.is_empty() {
        return Ok(Answer::Nothing);
    }
    let text = text_of(&blocks, waiting.len());
    for block in blocks {
        tracing::info!(name: "recap.told", about = block.session, "recap.told");
        told.note(block.session, block.digest);
    }
    if let Err(error) = told.keep(hand.state_dir()) {
        tracing::warn!(name: "recap.told_not_kept", error = format!("{error:#}"), "recap.told_not_kept");
    }
    Ok(Answer::ForAgent(text))
}

fn opened_store(state_dir: &Path) -> Option<Store> {
    let path = state_dir.join(wf::DATABASE_FILE);
    if !path.exists() {
        return None;
    }
    Store::open_to_read(&path)
        .inspect_err(|error| {
            tracing::info!(name: "recap.state_unread", error = error.to_string(), "recap.state_unread");
        })
        .ok()
}

fn transcripts_of(wanted: &HashSet<&str>) -> anyhow::Result<HashMap<String, PathBuf>> {
    let mut found = HashMap::new();
    let Some(projects) = lane::default_projects_dir().filter(|dir| dir.is_dir()) else {
        return Ok(found);
    };
    let unread = || format!("cannot list {}", projects.display());
    for project in projects.read_dir().with_context(unread)? {
        let Ok(files) = project.with_context(unread)?.path().read_dir() else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            let is_a_transcript = path
                .extension()
                .is_some_and(|extension| extension == lane::TRANSCRIPT_EXTENSION);
            if is_a_transcript
                && let Some(id) = path.file_stem().and_then(|stem| stem.to_str())
                && wanted.contains(id)
            {
                found.insert(id.to_owned(), path);
            }
        }
    }
    Ok(found)
}

fn first_folder_in(transcript: &Path) -> anyhow::Result<Option<PathBuf>> {
    let unread = || format!("cannot read the transcript {}", transcript.display());
    for line in BufReader::new(File::open(transcript).with_context(unread)?).split(b'\n') {
        let ran_in = serde_json::from_slice::<RanIn>(&line.with_context(unread)?);
        if let Ok(RanIn { cwd: Some(folder) }) = ran_in {
            return Ok(Some(folder));
        }
    }
    Ok(None)
}

fn repository_around(folder: &Path) -> Option<String> {
    WorkTree::around(folder).map(|tree| tree.repository)
}

impl<'a> Known<'a> {
    fn about(
        mentions: &[Mention],
        folder: &Path,
        hand: &'a Hand<'_, ()>,
    ) -> anyhow::Result<Known<'a>> {
        let chats: BTreeSet<String> = mentions.iter().flat_map(Mention::chats).collect();
        let home = SessionIds::of(|name| std::env::var(name).ok()).t3_home;
        let chats = match lane::sessions_of_threads(home.as_deref(), &chats) {
            Ok(chats) => chats,
            Err(lane::NotCopied::NoHome | lane::NotCopied::NoStore(_)) => HashMap::new(),
            Err(error) => {
                tracing::warn!(name: "recap.chats_unread", %error, "recap.chats_unread");
                HashMap::new()
            }
        };
        let wanted: HashSet<&str> = chats
            .values()
            .flatten()
            .map(|session| session.id.as_str())
            .chain(
                mentions
                    .iter()
                    .flat_map(|mention| &mention.inside)
                    .map(String::as_str),
            )
            .collect();
        Ok(Known {
            state_dir: hand.state_dir(),
            store: opened_store(hand.state_dir()),
            transcripts: transcripts_of(&wanted)?,
            chats,
            repository: repository_around(hand.root().unwrap_or(folder)),
        })
    }

    fn opened(&self, session: &str) -> anyhow::Result<Option<OpenedSession>> {
        let Some(store) = &self.store else {
            return Ok(None);
        };
        let app = App::ClaudeCode.to_string();
        Ok(tracker::opened_session(store.sql()?, &app, session)?)
    }

    fn kept(&self, session: &str) -> Option<Recap> {
        kept_of(self.state_dir, &App::ClaudeCode.to_string(), session)
            .unwrap_or_else(|error| {
                tracing::warn!(name: "recap.kept_unread", about = session, error = format!("{error:#}"), "recap.kept_unread");
                None
            })
    }

    fn is_a_session(&self, id: &str) -> anyhow::Result<bool> {
        Ok(self.transcripts.contains_key(id)
            || self.kept(id).is_some()
            || self.opened(id)?.is_some())
    }

    fn last_of(&self, chat: &str, this_session: &str) -> Option<(ThreadSession, Chat)> {
        let all = self.chats.get(chat)?;
        let mut others: Vec<&ThreadSession> = Vec::new();
        for session in all.iter().filter(|session| session.id != this_session) {
            others.retain(|other| other.id != session.id);
            others.push(session);
        }
        let last = (*others.last()?).clone();
        let chat = Chat {
            id: chat.to_owned(),
            earlier: others.len() - 1,
            is_this_one: all.iter().any(|session| session.id == this_session),
        };
        Some((last, chat))
    }

    fn pointed_at(&self, mentions: &[Mention], this_session: &str) -> anyhow::Result<Vec<Pointed>> {
        let mut pointed: Vec<Pointed> = Vec::new();
        let mut add = |session: ThreadSession, chat: Option<Chat>, by_hand: bool| match pointed
            .iter_mut()
            .find(|known| known.session == session)
        {
            Some(known) => {
                known.by_hand |= by_hand;
                if known.chat.is_none() {
                    known.chat = chat;
                }
            }
            None => pointed.push(Pointed {
                session,
                chat,
                by_hand,
            }),
        };
        for mention in mentions {
            let is_known = |chat: &&String| self.chats.contains_key(*chat);
            if let Some(chat) = mention.whole.iter().find(is_known) {
                if let Some((session, chat)) = self.last_of(chat, this_session) {
                    add(session, Some(chat), mention.by_hand);
                }
                continue;
            }
            for id in mention.inside.iter().filter(|id| *id != this_session) {
                let launched = in_a_launched_chat(id);
                if let Some(chat) = [id, &launched].into_iter().find(is_known) {
                    if let Some((session, chat)) = self.last_of(chat, this_session) {
                        add(session, Some(chat), mention.by_hand);
                    }
                } else if self.is_a_session(id)? {
                    let session = ThreadSession {
                        driver: T3_CLAUDE_DRIVER.to_owned(),
                        id: id.clone(),
                    };
                    add(session, None, mention.by_hand);
                }
            }
        }
        pointed.sort_by_key(|pointed| !pointed.by_hand);
        Ok(pointed)
    }

    fn look_at(&self, pointed: &Pointed) -> anyhow::Result<Option<Found>> {
        let ThreadSession { driver, id } = &pointed.session;
        let only_if_typed = |why: String| pointed.by_hand.then_some(Found::NoRecap(why));
        if driver != T3_CLAUDE_DRIVER {
            let why = format!("It ran in {driver}, whose sessions have no recap.");
            return Ok(only_if_typed(why));
        }
        if let Some(why) = lane::forgotten_on_request(self.state_dir, id) {
            return Ok(only_if_typed(format!("There is no recap of it: {why}.")));
        }
        if let Some(recap) = self.kept(id) {
            return Ok(Some(Found::Made(Box::new(recap))));
        }
        let Some(transcript) = self.transcripts.get(id) else {
            let why = "Neither a recap nor a transcript of it is on this machine.";
            return Ok(only_if_typed(why.to_owned()));
        };
        let folder = match first_folder_in(transcript) {
            Ok(folder) => folder,
            Err(error) => {
                tracing::warn!(name: "recap.transcript_unread", about = id, error = format!("{error:#}"), "recap.transcript_unread");
                let why = "Its transcript could not be read, so there is no recap of it.";
                return Ok(only_if_typed(why.to_owned()));
            }
        };
        let ran_here = folder
            .as_deref()
            .and_then(repository_around)
            .is_some_and(|its| self.repository.as_ref() == Some(&its));
        if ran_here || self.opened(id)?.is_some() {
            return Ok(Some(Found::ToMake(transcript.clone())));
        }
        let Some(folder) = folder else {
            let why = "Its transcript names no folder, so its recap is not shown here.";
            return Ok(only_if_typed(why.to_owned()));
        };
        let named = cut_to(&folder.to_string_lossy(), LONGEST_FOLDER);
        Ok(only_if_typed(match folder.is_dir() {
            true => format!(
                "It ran outside this repository, in {named}, so its recap is not shown here."
            ),
            false => format!(
                "It ran in {named}, which is gone, so whether that was in this repository is not known and its recap is not shown here."
            ),
        }))
    }

    fn head(&self, pointed: &Pointed) -> anyhow::Result<String> {
        let id = &pointed.session.id;
        let mut head = match &pointed.chat {
            None => format!("Session {id}."),
            Some(Chat {
                id: chat,
                earlier,
                is_this_one,
            }) => {
                let last = match is_this_one {
                    true => "the last before this one",
                    false => "the last",
                };
                let earlier = match earlier {
                    0 => String::from("no earlier one"),
                    _ => counted(*earlier as u64, "earlier one"),
                };
                format!("Session {id}, {last} in the chat {chat}, which had {earlier}.")
            }
        };
        let is_at_work = self.opened(id)?.is_some_and(|opened| {
            opened.state == State::Open && opened.process.is_none_or(|process| process.still_runs())
        });
        if is_at_work {
            head.push_str(" It is still at work, so more may have happened since.");
        }
        Ok(head)
    }

    fn block(&self, pointed: &Pointed, found: Found) -> anyhow::Result<Block> {
        let session = pointed.session.id.clone();
        let digest = found.digest()?;
        let head = self.head(pointed)?;
        let factory = wf::executable()?.to_string_lossy().into_owned();
        let command = lane::shell_join(&[&factory, SESSIONS, SHOW, &session].map(str::to_owned));
        let (head, recap, command) = match found {
            Found::Made(recap) => (head, Some(recap), Some(command)),
            Found::ToMake(_) => (format!("{head} {NOT_IN_TIME}"), None, Some(command)),
            Found::NoRecap(why) => (format!("{head} {why}"), None, None),
        };
        Ok(Block {
            session,
            digest,
            head,
            recap,
            command,
        })
    }
}

pub fn what_a_link_points_at(
    link: &str,
    this_session: &str,
    folder: &Path,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<PointsAt>> {
    let mut mentions = mentions_in(link);
    for mention in &mut mentions {
        mention.by_hand = true;
    }
    let known = Known::about(&mentions, folder, hand)?;
    let Some(pointed) = known
        .pointed_at(&mentions, this_session)?
        .into_iter()
        .next()
    else {
        let is_its = |session: &ThreadSession| session.id == this_session;
        let names_it = mentions
            .iter()
            .any(|mention| mention.inside.iter().any(|id| id == this_session))
            || known.chats.values().flatten().any(is_its);
        return Ok(names_it.then_some(PointsAt::ThisSession));
    };
    let session = pointed.session.id.clone();
    Ok(match known.look_at(&pointed)? {
        None => None,
        Some(Found::NoRecap(why)) => Some(PointsAt::NotShown { session, why }),
        Some(Found::Made(_) | Found::ToMake(_)) => {
            let asked = together::first_asked(&Session::new(App::ClaudeCode, &session))?;
            Some(PointsAt::Session { session, asked })
        }
    })
}

impl Making {
    fn within_the_time_of(hand: &Hand<'_, ()>) -> Making {
        let given = hand.time_left_to_answer().map_or(Duration::MAX, |left| {
            left / 5 * FIFTHS_OF_THE_TIME_LEFT_FOR_MAKING
        });
        Making {
            maker: Maker::by(hand),
            began: os::call_began(),
            given,
        }
    }

    fn time_left(&self) -> Duration {
        self.given.saturating_sub(self.began.elapsed())
    }

    fn made_in_time(&self, mut found: Vec<(Pointed, Found)>) -> Vec<(Pointed, Found)> {
        if self.time_left().is_zero() {
            return found;
        }
        let (sender, receiver) = mpsc::channel();
        for (nth, (pointed, found)) in found.iter().enumerate() {
            let Found::ToMake(transcript) = found else {
                continue;
            };
            let (sender, maker, transcript) =
                (sender.clone(), self.maker.clone(), transcript.clone());
            let session = Session::new(App::ClaudeCode, &pointed.session.id);
            let span = tracing::Span::current();
            std::thread::spawn(move || {
                let _entered = span.enter();
                match maker.made_of(&transcript, &session, Made::FromItsTranscript) {
                    Ok(recap) => {
                        let _ = sender.send((nth, Box::new(recap)));
                    }
                    Err(error) => {
                        tracing::warn!(name: "recap.not_made", about = session.id, error = format!("{error:#}"), "recap.not_made");
                    }
                }
            });
        }
        drop(sender);
        while let Ok((nth, recap)) = receiver.recv_timeout(self.time_left()) {
            if let Some((_, found)) = found.get_mut(nth) {
                *found = Found::Made(recap);
            }
        }
        found
    }
}

fn digest_of(told: &[u8]) -> String {
    format!("{:x}", Sha256::digest(told))
}

fn digest_of_recap(recap: &Recap) -> anyhow::Result<String> {
    let whenever_written = Recap {
        written_at: Timestamp::UNIX_EPOCH,
        ..recap.clone()
    };
    Ok(digest_of(&serde_json::to_vec(&whenever_written)?))
}

fn letters(text: &str) -> usize {
    text.chars().count()
}

fn text_of(blocks: &[Block], not_looked_at: usize) -> String {
    let more = |block: &Block| {
        let command = block.command.as_ref()?;
        Some(format!("The whole recap: {command}"))
    };
    let left_out = (not_looked_at > 0).then(|| {
        let left_out = counted(not_looked_at as u64, "more session");
        format!("The message names {left_out}, not shown here.")
    });
    let around: usize = blocks
        .iter()
        .flat_map(|block| [Some(block.head.clone()), more(block)])
        .chain([Some(INTRODUCTION.to_owned()), left_out.clone()])
        .flatten()
        .map(|text| letters(&text) + 2)
        .sum();
    let mut left = LONGEST_TOLD.saturating_sub(around);
    let mut by_length: Vec<(usize, &Recap)> = blocks
        .iter()
        .enumerate()
        .filter_map(|(nth, block)| Some((nth, block.recap.as_deref()?)))
        .collect();
    by_length.sort_by_key(|(_, recap)| letters(&recap.to_string()));
    let mut bodies: HashMap<usize, String> = HashMap::new();
    let count = by_length.len();
    for (done, (nth, recap)) in by_length.into_iter().enumerate() {
        let lines = recap.within(left / (count - done));
        let body = lines[LINES_THAT_NAME_THE_SESSION.min(lines.len())..].join("\n");
        left = left.saturating_sub(letters(&body) + 1);
        bodies.insert(nth, body);
    }
    let told = blocks.iter().enumerate().map(|(nth, block)| {
        [Some(block.head.clone()), bodies.remove(&nth), more(block)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
    });
    std::iter::once(INTRODUCTION.to_owned())
        .chain(told)
        .chain(left_out)
        .collect::<Vec<_>>()
        .join("\n\n")
}
