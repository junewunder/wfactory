use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use lane::Forgotten;
use wf::Hand;
use wf::report::checkout::folders_of;

use crate::check::NamedChecks;
use crate::facts::Facts;
use crate::logged::Log;
use crate::reading::facts_of;

const SUBAGENTS_DIR: &str = "subagents";
const SUBAGENTS_FILE_PREFIX: &str = "agent-";

struct Transcript {
    path: PathBuf,
    written: Timestamp,
}

pub struct Sessions {
    transcripts: BTreeMap<String, Transcript>,
    log: Log,
    named: NamedChecks,
    forgotten: Forgotten,
}

impl Sessions {
    pub fn find(hand: &Hand<'_, ()>, folders: &[PathBuf]) -> anyhow::Result<Sessions> {
        let log = Log::open(hand.state_dir())?;
        let named = NamedChecks::new(
            hand.owner_checks()
                .iter()
                .map(|check| check.run.command.clone())
                .chain(log.checks_offered.iter().cloned()),
        );
        let mut found = Sessions {
            transcripts: BTreeMap::new(),
            log,
            named,
            forgotten: Forgotten::read(hand.state_dir())?,
        };
        for folder in folders {
            found.add_folder(folder)?;
        }
        if let Some(projects) = lane::default_projects_dir().filter(|projects| projects.is_dir()) {
            let checkout = folders_of(hand.root()?, Some(hand.state_dir()), &projects)?;
            for read in &checkout.read {
                found.add_folder(Path::new(&read.folder))?;
            }
            found.add_lanes(&projects)?;
        }
        Ok(found)
    }

    fn add_folder(&mut self, folder: &Path) -> anyhow::Result<()> {
        for path in lane::transcript_files(folder)? {
            let below = path.strip_prefix(folder).unwrap_or(&path);
            let of_a_subagent = below
                .components()
                .any(|part| part.as_os_str() == SUBAGENTS_DIR)
                || path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(SUBAGENTS_FILE_PREFIX));
            if !of_a_subagent {
                self.add(path)?;
            }
        }
        Ok(())
    }

    fn add_lanes(&mut self, projects: &Path) -> anyhow::Result<()> {
        let paths: Vec<PathBuf> = self
            .log
            .lane_sessions()
            .flat_map(|(session, workspaces)| {
                workspaces.into_iter().map(move |workspace| {
                    projects
                        .join(lane::project_dir_name(&workspace))
                        .join(session)
                        .with_added_extension(lane::TRANSCRIPT_EXTENSION)
                })
            })
            .filter(|path| path.is_file())
            .collect();
        paths.into_iter().try_for_each(|path| self.add(path))
    }

    fn add(&mut self, path: PathBuf) -> anyhow::Result<()> {
        let Some(session) = path.file_stem().map(|stem| stem.to_string_lossy()) else {
            return Ok(());
        };
        let session = session.into_owned();
        let written = std::fs::metadata(&path)
            .and_then(|about| about.modified())
            .map_err(anyhow::Error::from)
            .and_then(|written| Ok(Timestamp::try_from(written)?))
            .with_context(|| format!("cannot look at the transcript {}", path.display()))?;
        let newer_is_known = self
            .transcripts
            .get(&session)
            .is_some_and(|known| known.written >= written);
        if !newer_is_known {
            self.transcripts
                .insert(session, Transcript { path, written });
        }
        Ok(())
    }

    pub fn lane_sessions_without_an_id(&self) -> usize {
        self.log.lane_sessions_without_an_id
    }

    pub fn forgotten_since(&self, session: &str) -> Option<Timestamp> {
        self.forgotten.since(session)
    }

    pub fn left_out_on_request(&self) -> usize {
        self.forgotten
            .sessions()
            .filter(|session| self.knows(session))
            .count()
    }

    pub(crate) fn knows(&self, session: &str) -> bool {
        self.transcript_of(session).is_some() || self.log.has_a_lane_session(session)
    }

    pub(crate) fn transcript_of(&self, session: &str) -> Option<&Path> {
        self.transcripts
            .get(session)
            .map(|transcript| transcript.path.as_path())
    }

    pub fn facts(&self, session: &str) -> anyhow::Result<Option<Facts>> {
        if self.forgotten.has(session) {
            return Ok(None);
        }
        match self.transcripts.get(session) {
            Some(transcript) => self.read(session, &transcript.path).map(Some),
            None => Ok(self.log.facts_of(&[session], &self.named)?.pop()),
        }
    }

    pub fn since(&self, since: Option<Timestamp>) -> anyhow::Result<Vec<Facts>> {
        let mut every = Vec::new();
        for (session, transcript) in &self.transcripts {
            if self.forgotten.has(session) {
                continue;
            }
            if since.is_none_or(|since| transcript.written >= since) {
                every.push(self.read(session, &transcript.path)?);
            }
        }
        let only_logged: Vec<&str> = self
            .log
            .lane_sessions()
            .map(|(session, _)| session)
            .filter(|session| {
                !self.transcripts.contains_key(*session) && !self.forgotten.has(session)
            })
            .collect();
        every.extend(self.log.facts_of(&only_logged, &self.named)?);
        let seen_last = |facts: &Facts| facts.last_event.or(facts.first_event);
        every.retain(|facts| {
            seen_last(facts).is_none_or(|last| since.is_none_or(|since| last >= since))
        });
        every.sort_by_key(|facts| std::cmp::Reverse(seen_last(facts)));
        Ok(every)
    }

    fn read(&self, session: &str, path: &Path) -> anyhow::Result<Facts> {
        let cannot_read = || format!("cannot read the transcript {}", path.display());
        let file = File::open(path).with_context(cannot_read)?;
        let mut facts =
            facts_of(session, BufReader::new(file), &self.named).with_context(cannot_read)?;
        self.log.add_to(&mut facts);
        Ok(facts)
    }
}
