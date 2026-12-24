use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use tracker::Looked;

use super::work_tree::WorkTree;
use crate::hook::Event;
use crate::opened::file_name;

const DIR: &str = "first-looks";
const NOT_YET_IN_THE_STORE: &str = "look";

#[derive(Serialize, Deserialize)]
struct Line {
    work_tree: String,
    repository: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    watched: Option<Watched>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watched {
    pub head: Option<String>,
}

pub struct LookedIn {
    path: PathBuf,
    locked: File,
    lines: Vec<Line>,
}

impl LookedIn {
    pub fn of(
        state_dir: &Path,
        event: &Event,
        nothing_done_yet: bool,
    ) -> anyhow::Result<Option<LookedIn>> {
        let dir = state_dir.join(DIR);
        let path = dir.join(file_name(event.app, &event.session));
        if nothing_done_yet {
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let opened = File::options()
            .read(true)
            .append(true)
            .create(nothing_done_yet)
            .open(&path);
        let mut locked = match opened {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            opened => opened.with_context(|| format!("cannot open {}", path.display()))?,
        };
        locked
            .lock()
            .with_context(|| format!("cannot lock {}", path.display()))?;
        let mut text = String::new();
        locked
            .read_to_string(&mut text)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let lines = text
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<Line>, _>>()
            .with_context(|| format!("cannot read {}", path.display()))?;
        let knows_where_it_began = nothing_done_yet || !lines.is_empty();
        Ok(knows_where_it_began.then_some(LookedIn {
            path,
            locked,
            lines,
        }))
    }

    pub fn repository(&self) -> Option<&str> {
        self.lines.first().map(|line| line.repository.as_str())
    }

    pub fn is_first_in(&mut self, tree: &WorkTree) -> anyhow::Result<bool> {
        let elsewhere = self
            .repository()
            .is_some_and(|repository| repository != tree.repository);
        if elsewhere || self.lines.iter().any(|line| line.work_tree == tree.top) {
            return Ok(false);
        }
        self.note(tree, None)?;
        Ok(true)
    }

    pub fn watched(&self, tree: &WorkTree) -> Option<&Watched> {
        let mut latest_first = self.lines.iter().rev();
        latest_first
            .find(|line| line.work_tree == tree.top)
            .and_then(|line| line.watched.as_ref())
    }

    pub fn watch(&mut self, tree: &WorkTree, head: Option<String>) -> anyhow::Result<()> {
        self.note(tree, Some(Watched { head }))
    }

    fn note(&mut self, tree: &WorkTree, watched: Option<Watched>) -> anyhow::Result<()> {
        let line = Line {
            work_tree: tree.top.clone(),
            repository: tree.repository.clone(),
            watched,
        };
        let mut written = serde_json::to_vec(&line)?;
        written.push(b'\n');
        self.locked
            .write_all(&written)
            .context("cannot note that the session was here")?;
        self.lines.push(line);
        Ok(())
    }

    fn file_of_look(&self, nth: usize) -> PathBuf {
        let mut name = self.path.clone().into_os_string();
        name.push(format!(".{nth}.{NOT_YET_IN_THE_STORE}"));
        PathBuf::from(name)
    }

    pub fn set_aside(&self, looked: &Looked) -> anyhow::Result<()> {
        let nth = self
            .lines
            .iter()
            .position(|line| line.work_tree == looked.work_tree)
            .context("a look is set aside only for a tree noted before")?;
        let path = self.file_of_look(nth);
        let partial = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        serde_json::to_writer(&partial, looked)?;
        partial
            .persist(&path)
            .with_context(|| format!("cannot write {}", path.display()))?;
        Ok(())
    }

    pub fn looks_set_aside(&self) -> Vec<PathBuf> {
        (0..self.lines.len())
            .map(|nth| self.file_of_look(nth))
            .filter(|path| path.exists())
            .collect()
    }
}

pub fn read(look_set_aside: &Path) -> anyhow::Result<Looked> {
    let unread = || format!("cannot read {}", look_set_aside.display());
    let text = std::fs::read(look_set_aside).with_context(unread)?;
    serde_json::from_slice(&text).with_context(unread)
}
