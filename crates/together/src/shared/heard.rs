use std::path::PathBuf;

use machines::Machine;
use machines::shared_change::{Event as Change, State};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::File;
use crate::kept::{Folder, Locked};
use crate::note::Session;
use crate::path_text;

pub const SHARED: &str = "shared";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Notice {
    other: Session,
    #[serde(with = "path_text")]
    work_tree: PathBuf,
    #[serde(with = "path_text")]
    path: PathBuf,
    #[serde(serialize_with = "as_word", deserialize_with = "from_word")]
    state: State,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Heard {
    pub session: Session,
    notices: Vec<Notice>,
}

fn as_word<S: Serializer>(state: &State, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(state)
}

fn from_word<'de, D: Deserializer<'de>>(deserializer: D) -> Result<State, D::Error> {
    String::deserialize(deserializer)?
        .parse()
        .map_err(serde::de::Error::custom)
}

impl Notice {
    fn is_about(&self, other: &Session, file: &File) -> bool {
        self.other == *other && self.work_tree == file.work_tree && self.path == file.path
    }

    fn moves(&mut self, session: &Session, on: Change) -> anyhow::Result<()> {
        let from = self.state;
        self.state = machines::step(from, on)?;
        tracing::info!(
            name: "together.shared_change",
            machine = State::NAME,
            session = session.id,
            other = self.other.id,
            from = %from,
            event = %on,
            to = %self.state,
            "together.shared_change"
        );
        Ok(())
    }
}

impl Heard {
    pub fn read(folder: &Folder, session: &Session) -> anyhow::Result<Heard> {
        let kept = folder.read(&session.file_in(SHARED))?;
        Ok(kept.unwrap_or_else(|| Heard {
            session: session.clone(),
            notices: Vec::new(),
        }))
    }

    pub fn all(folder: &Folder) -> anyhow::Result<Vec<Heard>> {
        folder.read_all(SHARED)
    }

    pub fn has_some_waiting(&self) -> bool {
        let mut notices = self.notices.iter();
        notices.any(|notice| notice.state == State::Waiting)
    }

    pub fn waiting(&self) -> Vec<(Session, File)> {
        self.notices
            .iter()
            .filter(|notice| notice.state == State::Waiting)
            .map(|notice| {
                let file = File {
                    work_tree: notice.work_tree.clone(),
                    path: notice.path.clone(),
                };
                (notice.other.clone(), file)
            })
            .collect()
    }

    fn about(&mut self, other: &Session, file: &File) -> Option<&mut Notice> {
        let mut notices = self.notices.iter_mut();
        notices.find(|notice| notice.is_about(other, file))
    }

    pub fn told_of<'a>(&'a self, file: &'a File) -> impl Iterator<Item = &'a Session> {
        self.notices
            .iter()
            .filter(|notice| notice.state == State::Told && notice.is_about(&notice.other, file))
            .map(|notice| &notice.other)
    }

    pub fn wait_to_tell(&mut self, other: &Session, file: &File) -> anyhow::Result<bool> {
        let session = self.session.clone();
        match self.about(other, file) {
            Some(past) if past.state == State::Past => {
                past.moves(&session, Change::ChangeAgain)?;
                Ok(true)
            }
            Some(_) => Ok(false),
            None => {
                self.notices.push(Notice {
                    other: other.clone(),
                    work_tree: file.work_tree.clone(),
                    path: file.path.clone(),
                    state: State::INITIAL,
                });
                Ok(true)
            }
        }
    }

    pub fn tell(&mut self, other: &Session, file: &File) -> anyhow::Result<()> {
        let session = self.session.clone();
        match self.about(other, file) {
            Some(notice) => notice.moves(&session, Change::Tell),
            None => Ok(()),
        }
    }

    pub fn settle(&mut self, other: &Session, file: &File) -> anyhow::Result<()> {
        let session = self.session.clone();
        match self.about(other, file) {
            Some(notice) if notice.state == State::Waiting => {
                notice.moves(&session, Change::Settle)
            }
            _ => Ok(()),
        }
    }

    pub fn keep(&self, locked: &Locked<'_>) -> anyhow::Result<()> {
        if locked.keeps_nothing_of(&self.session.id) {
            return Ok(());
        }
        locked.write(&self.session.file_in(SHARED), self)
    }

    pub fn forget(locked: &Locked<'_>, session: &Session) -> anyhow::Result<bool> {
        for mut heard in locked.read_all::<Heard>(SHARED)? {
            let known = heard.notices.len();
            heard.notices.retain(|notice| notice.other != *session);
            if heard.notices.len() < known {
                locked.write(&heard.session.file_in(SHARED), &heard)?;
            }
        }
        locked.remove(&session.file_in(SHARED))
    }
}
