use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use machines::pull_request_news::{Event, State};
use machines::{Machine, step};
use serde::{Deserialize, Serialize};
use wf::Timestamp;
use wf::hook::KeptForSession;

use crate::branch::branch_here;

const OF_SESSIONS: &str = "pull-request-news";
const TOLD: &str = "pull-request-news-told";
const MOST_ITEMS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    pub at: i64,
    pub root: String,
    pub branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub says: String,
    pub is_still_the_authors_turn: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum News {
    ItEnded(Item),
    OfAnOpenOne { heading: String, items: Vec<Item> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub number: u64,
    pub news: News,
}

impl Found {
    fn items(&self) -> &[Item] {
        match &self.news {
            News::ItEnded(item) => std::slice::from_ref(item),
            News::OfAnOpenOne { items, .. } => items,
        }
    }

    fn worth_telling(&self, told: &BTreeSet<String>) -> Vec<&Item> {
        let (new, told_before): (Vec<&Item>, Vec<&Item>) = self
            .items()
            .iter()
            .partition(|item| !told.contains(&item.id));
        let still_open = told_before
            .into_iter()
            .filter(|item| item.is_still_the_authors_turn);
        new.into_iter().chain(still_open).collect()
    }

    fn text(&self, named: &[&Item], more: usize) -> String {
        let mut lines = Vec::new();
        let begins = match &self.news {
            News::ItEnded(_) => "",
            News::OfAnOpenOne { heading, .. } => {
                lines.push(heading.clone());
                "- "
            }
        };
        lines.extend(named.iter().map(|item| format!("{begins}{}", item.says)));
        if more > 0 {
            lines.push(format!("- and {more} more"));
        }
        lines.join("\n")
    }
}

struct Told {
    file: PathBuf,
    ids: BTreeSet<String>,
}

impl Told {
    fn read(state_dir: &Path, number: u64) -> anyhow::Result<Told> {
        let file = state_dir.join(TOLD).join(format!("{number}.json"));
        let ids = match std::fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text)
                .with_context(|| format!("cannot read {}", file.display()))?,
            Err(error) if error.kind() == ErrorKind::NotFound => BTreeSet::new(),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", file.display()));
            }
        };
        Ok(Told { file, ids })
    }

    fn add(&mut self, items: &[&Item]) -> anyhow::Result<()> {
        self.ids.extend(items.iter().map(|item| item.id.clone()));
        let folder = self.file.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
        let partial = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer(&partial, &self.ids)?;
        partial
            .persist(&self.file)
            .with_context(|| format!("cannot write {}", self.file.display()))?;
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Kept {
    state: String,
    asked: Asked,
    found: Option<Found>,
}

impl Kept {
    fn state(&self) -> State {
        self.state.parse().unwrap_or(State::INITIAL)
    }

    fn moves(&mut self, event: Event) -> anyhow::Result<()> {
        let from = self.state();
        let to = step(from, event)?;
        tracing::info!(
            name: "pull_request_news.moved",
            machine = State::NAME,
            number = self.found.as_ref().map(|found| found.number),
            from = %from,
            event = %event,
            to = %to,
            "pull_request_news.moved"
        );
        self.state = to.to_string();
        Ok(())
    }
}

pub struct NewsOfSession<'a> {
    state_dir: &'a Path,
    kept: KeptForSession,
}

impl NewsOfSession<'_> {
    pub fn in_state<'a>(state_dir: &'a Path, session: &str) -> NewsOfSession<'a> {
        NewsOfSession {
            state_dir,
            kept: KeptForSession::in_folder(state_dir, OF_SESSIONS, session),
        }
    }

    fn read(&self) -> anyhow::Result<Option<Kept>> {
        self.kept.read()
    }

    pub fn waits(&self) -> bool {
        matches!(self.read(), Ok(Some(kept)) if kept.state() == State::Waiting)
    }

    pub fn ask(&self, asked: Asked, now: Timestamp) -> anyhow::Result<()> {
        let _locked = self.kept.lock()?;
        let before = self.read().ok().flatten();
        let mut kept = Kept {
            state: before
                .map_or(State::INITIAL, |kept| kept.state())
                .to_string(),
            asked,
            found: None,
        };
        kept.moves(Event::Ask)?;
        self.kept.write(&kept, now)
    }

    fn looking_since(&self, at: i64) -> anyhow::Result<Option<Kept>> {
        let kept = self.read()?;
        Ok(kept.filter(|kept| kept.asked.at == at && kept.state() == State::Looking))
    }

    pub fn asked(&self, at: i64) -> anyhow::Result<Option<Asked>> {
        Ok(self.looking_since(at)?.map(|kept| kept.asked))
    }

    pub fn found<E>(
        &self,
        at: i64,
        found: Result<Option<&Found>, E>,
        now: Timestamp,
    ) -> anyhow::Result<()> {
        let _locked = self.kept.lock()?;
        let Some(mut kept) = self.looking_since(at)? else {
            return Ok(());
        };
        let event = match found {
            Err(_) => Event::Fail,
            Ok(None) => Event::FindNone,
            Ok(Some(found)) => {
                let told = Told::read(self.state_dir, found.number)?;
                match found.worth_telling(&told.ids).is_empty() {
                    true => Event::FindNone,
                    false => {
                        kept.found = Some(found.clone());
                        Event::FindNews
                    }
                }
            }
        };
        kept.moves(event)?;
        self.kept.write(&kept, now)
    }

    pub fn tell(&self, now: Timestamp) -> anyhow::Result<Option<String>> {
        let _locked = self.kept.lock()?;
        let Some(mut kept) = self.read()?.filter(|kept| kept.state() == State::Waiting) else {
            return Ok(None);
        };
        let text = self.text_to_tell(&kept)?;
        kept.moves(match text {
            Some(_) => Event::Tell,
            None => Event::Drop,
        })?;
        kept.found = None;
        self.kept.write(&kept, now)?;
        Ok(text)
    }

    fn text_to_tell(&self, kept: &Kept) -> anyhow::Result<Option<String>> {
        let Some(found) = &kept.found else {
            return Ok(None);
        };
        let is_on_it =
            branch_here(Path::new(&kept.asked.root))?.as_ref() == Some(&kept.asked.branch);
        if !is_on_it {
            return Ok(None);
        }
        let mut told = Told::read(self.state_dir, found.number)?;
        let items = found.worth_telling(&told.ids);
        if items.is_empty() {
            return Ok(None);
        }
        let named = &items[..items.len().min(MOST_ITEMS)];
        let text = found.text(named, items.len() - named.len());
        told.add(named)?;
        Ok(Some(text))
    }
}
