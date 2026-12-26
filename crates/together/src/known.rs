use std::collections::{BTreeSet, HashMap};
use std::fs::Metadata;
use std::path::{Path, PathBuf};

use anyhow::Context;
use machines::Machine;
use machines::known_content::{Event as Change, State};
use serde::{Deserialize, Serialize};
use wf::first_look::{WorkTree, work_tree_holding};

use crate::git::Heads;
use crate::kept::{Folder, Locked};
use crate::note::{Content, Session};
use crate::on_disk::{Budget, Seen, look_at};
use crate::own_call::Began;
use crate::path_text;
use crate::state_text;

const KNOWN: &str = "known";
const GIT: &str = ".git";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownContent {
    #[serde(with = "path_text")]
    pub file: PathBuf,
    #[serde(with = "state_text")]
    state: State,
    seen: Option<Seen>,
    content: Content,
    pub at: i64,
    pub log_bytes: usize,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct KnownToAgent {
    subagent: Option<String>,
    files: Vec<KnownContent>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct KnownFiles {
    pub session: Session,
    agents: Vec<KnownToAgent>,
}

pub struct Differs {
    pub known: KnownContent,
    pub there: Option<Seen>,
    pub content: Content,
}

enum Compared {
    NotNow,
    Same(Option<Seen>),
    Differs(Differs),
}

pub enum Settled {
    Silently,
    ByTelling,
}

pub struct Here<'a> {
    pub now: i64,
    state_dir: &'a Path,
    log_bytes: HashMap<String, usize>,
    pub budget: Budget,
}

impl<'a> Here<'a> {
    pub fn new(now: i64, state_dir: &'a Path) -> Here<'a> {
        Here {
            now,
            state_dir,
            log_bytes: HashMap::new(),
            budget: Budget::of_one_look(),
        }
    }

    fn log_bytes_for(&mut self, file: &Path) -> anyhow::Result<usize> {
        let Some((tree, _)) = work_tree_holding(file) else {
            return Ok(0);
        };
        if let Some(known) = self.log_bytes.get(&tree.top) {
            return Ok(*known);
        }
        let bytes = Heads::of(&tree)?.log_bytes.unwrap_or_default();
        self.log_bytes.insert(tree.top, bytes);
        Ok(bytes)
    }

    fn is_kept_by_a_tool(&self, file: &Path) -> bool {
        let is_gits_own = file.components().any(|part| part.as_os_str() == GIT);
        let is_wfs_own = || {
            file.starts_with(self.state_dir)
                && WorkTree::around(file)
                    .is_none_or(|tree| self.state_dir.starts_with(tree.folder()))
        };
        is_gits_own || is_wfs_own()
    }

    fn known(
        &mut self,
        file: PathBuf,
        there: Option<Seen>,
        content: Content,
    ) -> anyhow::Result<KnownContent> {
        Ok(KnownContent {
            log_bytes: self.log_bytes_for(&file)?,
            file,
            state: State::INITIAL,
            seen: there.map(|seen| seen.trusted_before(self.now)),
            content,
            at: self.now,
        })
    }

    fn content(&mut self, file: &Path, there: Option<&Metadata>) -> Content {
        match there {
            None => Content::Deleted,
            Some(there) => self
                .budget
                .hash(file, there)
                .map_or(Content::NotRead, Content::Sha256),
        }
    }
}

impl KnownContent {
    fn compared(&self, here: &mut Here<'_>) -> Compared {
        if self.state != State::Current {
            return Compared::NotNow;
        }
        let Ok(there) = look_at(&self.file) else {
            return Compared::NotNow;
        };
        let seen = there.as_ref().map(Seen::of);
        if seen == self.seen {
            return Compared::NotNow;
        }
        let content = here.content(&self.file, there.as_ref());
        let has_its_size = seen.map(|seen| seen.size) == self.seen.map(|seen| seen.size);
        let is_the_same = match (&self.content, &content) {
            (Content::NotRead, _) => has_its_size,
            (_, Content::NotRead) if has_its_size => return Compared::NotNow,
            (then, now) => then == now,
        };
        if is_the_same {
            Compared::Same(seen)
        } else {
            Compared::Differs(Differs {
                known: self.clone(),
                there: seen,
                content,
            })
        }
    }

    fn may_have_changed(&self) -> bool {
        self.state == State::Current
            && look_at(&self.file).is_ok_and(|there| there.as_ref().map(Seen::of) != self.seen)
    }
}

fn step(files: &mut [&mut KnownContent], on: Change) -> anyhow::Result<()> {
    let mut moved = [(State::Current, 0_usize), (State::Outdated, 0)];
    for known in files {
        let from = known.state;
        known.state = machines::step(from, on)?;
        for (state, count) in &mut moved {
            *count += usize::from(*state == from && known.state != from);
        }
    }
    for (from, files) in moved.into_iter().filter(|(_, count)| *count > 0) {
        let to = machines::step(from, on)?;
        tracing::info!(
            name: "together.known_content",
            machine = State::NAME,
            files,
            from = %from,
            event = %on,
            to = %to,
            "together.known_content"
        );
    }
    Ok(())
}

impl KnownFiles {
    pub fn file_of(session: &Session) -> String {
        format!("{KNOWN}/{}", session.file_name())
    }

    pub fn of(folder: &Folder, session: &Session) -> anyhow::Result<KnownFiles> {
        let kept = folder.read(&KnownFiles::file_of(session))?;
        Ok(kept.unwrap_or_else(|| KnownFiles {
            session: session.clone(),
            agents: Vec::new(),
        }))
    }

    pub fn sessions(folder: &Folder) -> anyhow::Result<Vec<Session>> {
        let dir = folder.path(KNOWN);
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let unread = || format!("cannot list {}", dir.display());
        let mut sessions = Vec::new();
        for entry in dir.read_dir().with_context(unread)? {
            let name = entry.with_context(unread)?.file_name();
            let Some(name) = name.to_str().filter(|name| name.ends_with(".json")) else {
                continue;
            };
            let known: Option<KnownFiles> = folder.read(&format!("{KNOWN}/{name}"))?;
            sessions.extend(known.map(|known| known.session));
        }
        Ok(sessions)
    }

    pub fn write(&self, locked: &Locked<'_>) -> anyhow::Result<()> {
        locked.write(&KnownFiles::file_of(&self.session), self)
    }

    fn agent(&mut self, subagent: Option<&str>) -> &mut KnownToAgent {
        let nth = self
            .agents
            .iter()
            .position(|agent| agent.subagent.as_deref() == subagent)
            .unwrap_or_else(|| {
                self.agents.push(KnownToAgent {
                    subagent: subagent.map(str::to_owned),
                    files: Vec::new(),
                });
                self.agents.len() - 1
            });
        &mut self.agents[nth]
    }

    pub fn any_may_have_changed(&self, subagent: Option<&str>) -> bool {
        self.agents
            .iter()
            .filter(|agent| agent.subagent.as_deref() == subagent)
            .flat_map(|agent| &agent.files)
            .any(KnownContent::may_have_changed)
    }

    pub fn take(
        &mut self,
        subagent: Option<&str>,
        files: BTreeSet<PathBuf>,
        here: &mut Here<'_>,
    ) -> anyhow::Result<()> {
        let agent = self.agent(subagent);
        let mut places: HashMap<PathBuf, usize> = agent
            .files
            .iter()
            .enumerate()
            .map(|(nth, known)| (known.file.clone(), nth))
            .collect();
        let mut taken = BTreeSet::new();
        for file in files {
            if here.is_kept_by_a_tool(&file) {
                continue;
            }
            let Ok(there) = look_at(&file) else {
                continue;
            };
            let seen = there.as_ref().map(Seen::of);
            let nth = places.get(&file).copied();
            let before = nth.and_then(|nth| agent.files.get(nth));
            let content = match before {
                Some(before) if before.seen == seen => before.content.clone(),
                _ => here.content(&file, there.as_ref()),
            };
            let mut known = here.known(file.clone(), seen, content)?;
            if let Some(before) = before {
                known.state = before.state;
            }
            if let Some(place) = nth.and_then(|nth| agent.files.get_mut(nth)) {
                *place = known;
            } else {
                places.insert(file.clone(), agent.files.len());
                agent.files.push(known);
            }
            taken.insert(file);
        }
        let mut taken: Vec<&mut KnownContent> = agent
            .files
            .iter_mut()
            .filter(|known| taken.contains(&known.file))
            .collect();
        step(&mut taken, Change::ReadOrEdit)
    }

    pub fn take_as_it_was_before(
        &mut self,
        subagent: Option<&str>,
        file: PathBuf,
        (began, saw_the_move): (&Began, bool),
        here: &mut Here<'_>,
    ) -> anyhow::Result<()> {
        if here.is_kept_by_a_tool(&file) {
            return Ok(());
        }
        let log_bytes = match began.log_bytes_for(&file) {
            Some(bytes) if !saw_the_move => bytes,
            _ => here.log_bytes_for(&file)?,
        };
        let agent = self.agent(subagent);
        let nth = agent.files.iter().position(|known| known.file == file);
        let before = nth.and_then(|nth| agent.files.get(nth));
        let known = match before {
            Some(before) if before.state == State::Current => KnownContent {
                at: before.at.max(began.at),
                log_bytes: before.log_bytes.max(log_bytes),
                ..before.clone()
            },
            _ => KnownContent {
                file,
                state: before.map_or(State::INITIAL, |before| before.state),
                seen: None,
                content: Content::NotRead,
                at: began.at,
                log_bytes,
            },
        };
        let place = if let Some(place) = nth.and_then(|nth| agent.files.get_mut(nth)) {
            *place = known;
            place
        } else {
            agent.files.push(known);
            let last = agent.files.len() - 1;
            &mut agent.files[last]
        };
        step(&mut [place], Change::ReadOrEdit)
    }

    pub fn compare(
        &mut self,
        subagent: Option<&str>,
        here: &mut Here<'_>,
    ) -> anyhow::Result<Vec<Differs>> {
        let mut differ = Vec::new();
        for known in &mut self.agent(subagent).files {
            match known.compared(here) {
                Compared::NotNow => {}
                Compared::Same(seen) => {
                    *known = here.known(known.file.clone(), seen, known.content.clone())?;
                }
                Compared::Differs(differs) => differ.push(differs),
            }
        }
        Ok(differ)
    }

    pub fn settle(
        &mut self,
        subagent: Option<&str>,
        settled: HashMap<PathBuf, (Settled, Differs)>,
        here: &mut Here<'_>,
    ) -> anyhow::Result<()> {
        let mut settled = settled;
        let mut told = Vec::new();
        for known in &mut self.agent(subagent).files {
            let Some((how, differs)) = settled.remove(&known.file) else {
                continue;
            };
            *known = here.known(known.file.clone(), differs.there, differs.content)?;
            if matches!(how, Settled::ByTelling) {
                told.push(known);
            }
        }
        step(&mut told, Change::TellOfChange)
    }
}
