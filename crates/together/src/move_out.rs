mod command;
mod git;
mod plan;
mod restore;
mod there;
mod told;
mod tree;

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use machines::Machine;
use machines::move_out::{Event, State};
use serde::{Deserialize, Serialize};

use crate::calls::{as_word, from_word};
use crate::kept::{Folder, Locked};
use crate::note::Session;
use crate::path_text::{self, AnyPath};

use self::there::There;

pub use self::command::move_out_command;
pub use self::told::{MOVED_OUT, has_news_for, tell_of_the_new_folder};

const MOVES: &str = "moves";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedFile {
    pub path: AnyPath,
    pub was: There,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stays {
    pub path: AnyPath,
    pub why: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Move {
    pub session: Session,
    #[serde(with = "path_text")]
    pub checkout: PathBuf,
    #[serde(with = "path_text")]
    pub folder: PathBuf,
    pub branch: String,
    pub base: String,
    pub commit: String,
    pub files: Vec<MovedFile>,
    pub stays: Vec<Stays>,
    #[serde(serialize_with = "as_word", deserialize_with = "from_word")]
    pub state: State,
    pub told_subagents: Vec<String>,
}

impl Move {
    pub fn file(&self) -> String {
        self.session.file_in(MOVES)
    }

    pub fn of(folder: &Folder, session: &Session) -> anyhow::Result<Option<Move>> {
        folder.read(&session.file_in(MOVES))
    }

    pub fn all(folder: &Folder) -> anyhow::Result<Vec<Move>> {
        let dir = folder.path(MOVES);
        let unread = || format!("cannot list {}", dir.display());
        let entries = match dir.read_dir() {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries.with_context(unread)?,
        };
        let mut moves = Vec::new();
        for entry in entries {
            let name = entry.with_context(unread)?.file_name();
            if let Some(name) = name.to_str().filter(|name| name.ends_with(".json")) {
                moves.extend(folder.read(&format!("{MOVES}/{name}"))?);
            }
        }
        Ok(moves)
    }

    pub fn forget_that_of(locked: &Locked<'_>, session: &Session) -> anyhow::Result<()> {
        locked.remove(&session.file_in(MOVES)).map(|_| ())
    }

    fn keep(&self, locked: &Locked<'_>) -> anyhow::Result<()> {
        if self.state.is_final() {
            return Move::forget_that_of(locked, &self.session);
        }
        locked.write(&self.file(), self)
    }

    fn moves(&mut self, on: Event, locked: &Locked<'_>) -> anyhow::Result<()> {
        let from = self.state;
        self.state = machines::step(from, on)?;
        self.keep(locked)?;
        tracing::info!(
            name: "together.move_out",
            machine = State::NAME,
            session = self.session.id,
            branch = self.branch,
            files = self.files.len(),
            stays = self.stays.len(),
            from = %from,
            event = %on,
            to = %self.state,
            "together.move_out"
        );
        Ok(())
    }

    fn paths(&self) -> HashSet<&Path> {
        self.files
            .iter()
            .map(|file| file.path.0.as_path())
            .collect()
    }

    fn finish(&mut self, folder: &Folder) -> anyhow::Result<()> {
        if self.state == State::Planned {
            if let Err(why) = tree::make_branch(self) {
                self.moves(Event::GiveUp, &folder.lock()?)?;
                return Err(why.context("nothing was moved, since the new branch was not made"));
            }
            self.moves(Event::Commit, &folder.lock()?)?;
        }
        if self.state == State::Committed {
            if let Err(differs) = tree::make(self)? {
                tree::take_back(self)?;
                self.moves(Event::GiveUp, &folder.lock()?)?;
                anyhow::bail!(
                    "nothing was moved, and {} is as it was: in the new work tree {differs}. Run this again if that file was being written just now",
                    self.checkout.display()
                );
            }
            self.moves(Event::Check, &folder.lock()?)?;
        }
        if self.state == State::Checked {
            let locked = folder.lock()?;
            restore::restore(self, &locked)?;
            self.moves(Event::Restore, &locked)?;
        }
        Ok(())
    }
}
