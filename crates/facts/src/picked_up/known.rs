use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobMatcher};
use jiff::Timestamp;
use lane::SessionIds;
use serde::Deserialize;

use super::named::App;
use crate::mentions::mentions_in;
use crate::sessions::{SUBAGENTS_FILE_PREFIX, session_that_started};

const LINES_BEFORE_THE_FIRST_TIME: usize = 50;
const LINK_TO_A_CHAT: &str = "t3-thread://";

#[derive(Deserialize)]
struct Timed {
    timestamp: Option<Timestamp>,
}

struct Kept {
    app: App,
    below: String,
    path: PathBuf,
}

#[derive(Debug, Default)]
pub(super) struct Matched {
    pub others: BTreeSet<String>,
    pub has_own: bool,
}

pub(super) struct Known {
    pub projects: Option<PathBuf>,
    t3_home: Option<PathBuf>,
    kept: OnceCell<Vec<Kept>>,
    began: RefCell<HashMap<PathBuf, Option<Timestamp>>>,
    chats: RefCell<HashMap<String, Vec<String>>>,
}

fn first_time_in(transcript: &Path) -> Option<Timestamp> {
    BufReader::new(File::open(transcript).ok()?)
        .split(b'\n')
        .take(LINES_BEFORE_THE_FIRST_TIME)
        .map_while(Result::ok)
        .find_map(|line| serde_json::from_slice::<Timed>(&line).ok()?.timestamp)
}

impl Known {
    pub(super) fn on_this_machine() -> Known {
        Known {
            projects: lane::default_projects_dir(),
            t3_home: SessionIds::of(|name| std::env::var(name).ok()).t3_home,
            kept: OnceCell::new(),
            began: RefCell::default(),
            chats: RefCell::default(),
        }
    }

    fn folder_of(&self, app: App) -> Option<PathBuf> {
        match app {
            App::ClaudeCode => self.projects.clone(),
            App::Codex => {
                std::env::home_dir().map(|home| home.join(App::Codex.keeps_transcripts_in()))
            }
        }
    }

    fn kept(&self) -> &[Kept] {
        self.kept.get_or_init(|| {
            let mut kept = Vec::new();
            for app in App::ALL {
                let Some(top) = self.folder_of(app) else {
                    continue;
                };
                for path in lane::transcript_files(&top).unwrap_or_default() {
                    if let Ok(below) = path.strip_prefix(&top) {
                        let below = below.to_string_lossy().into_owned();
                        kept.push(Kept { app, below, path });
                    }
                }
            }
            kept
        })
    }

    fn had_begun(&self, transcript: &Path, at: Timestamp) -> bool {
        let mut began = self.began.borrow_mut();
        began
            .entry(transcript.to_path_buf())
            .or_insert_with(|| first_time_in(transcript))
            .is_none_or(|began| began <= at)
    }

    fn session_of(&self, kept: &Kept) -> Option<String> {
        let session = kept.app.session_of(&kept.below)?;
        match session.starts_with(SUBAGENTS_FILE_PREFIX) {
            true => session_that_started(&kept.path).ok().flatten(),
            false => Some(session),
        }
    }

    pub(super) fn session_kept_at(&self, app: App, below: &str) -> Option<String> {
        let path = self.folder_of(app)?.join(below);
        let below = below.to_owned();
        self.session_of(&Kept { app, below, path })
    }

    pub(super) fn matching(
        &self,
        app: App,
        patterns: &[String],
        own: &str,
        at: Timestamp,
        most: usize,
    ) -> Matched {
        let mut matched = Matched::default();
        let globs: Result<Vec<GlobMatcher>, _> = patterns
            .iter()
            .map(|pattern| GlobBuilder::new(pattern).literal_separator(true).build())
            .map(|glob| glob.map(|glob| glob.compile_matcher()))
            .collect();
        let Ok(globs) = globs else {
            return matched;
        };
        for kept in self.kept() {
            if matched.others.len() >= most && matched.has_own {
                break;
            }
            if kept.app != app || !globs.iter().all(|glob| glob.is_match(&kept.below)) {
                continue;
            }
            match self.session_of(kept) {
                Some(session) if session == own => matched.has_own = true,
                Some(session) if matched.others.len() < most && self.had_begun(&kept.path, at) => {
                    matched.others.insert(session);
                }
                _ => {}
            }
        }
        matched
    }

    pub(super) fn sessions_in_chat(&self, chat: &str) -> Vec<String> {
        let mut chats = self.chats.borrow_mut();
        chats
            .entry(chat.to_owned())
            .or_insert_with(|| {
                let asked = BTreeSet::from([chat.to_owned()]);
                lane::sessions_of_threads(self.t3_home.as_deref(), &asked)
                    .ok()
                    .and_then(|mut found| found.remove(chat))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|session| session.id)
                    .collect()
            })
            .clone()
    }

    fn is_a_session(&self, id: &str) -> bool {
        self.kept().iter().any(|kept| {
            kept.below.contains(id) && kept.app.session_of(&kept.below).as_deref() == Some(id)
        })
    }

    pub(super) fn is_pointed_at_an_earlier_session(&self, message: &str, own: &str) -> bool {
        let attached = lane::threads_attached_to(message);
        mentions_in(message)
            .iter()
            .filter(|mention| mention.by_hand)
            .any(|mention| {
                let chats: Vec<Vec<String>> = mention
                    .chats()
                    .map(|chat| self.sessions_in_chat(&chat))
                    .filter(|sessions| !sessions.is_empty())
                    .collect();
                if !chats.is_empty() {
                    return chats
                        .iter()
                        .any(|sessions| sessions.iter().all(|session| session != own));
                }
                let is_a_link_to_a_chat = mention.whole.iter().any(|chat| {
                    attached.contains(&chat.as_str())
                        || message.split(LINK_TO_A_CHAT).skip(1).any(|link| {
                            link.split([')', '>', ' ', '\n'])
                                .next()
                                .is_some_and(|link| link.contains(chat.as_str()))
                        })
                });
                is_a_link_to_a_chat
                    || mention
                        .inside
                        .iter()
                        .any(|id| id != own && self.is_a_session(id))
            })
    }
}
