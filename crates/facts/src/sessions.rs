mod worktrees;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use lane::Forgotten;
use serde::Serialize;
use serde_json::Value;
use wf::Hand;
use wf::guard::CheckoutsThen;
use wf::hook::App;
use wf::report::checkout::{CheckoutFolders, folders_of};

use self::worktrees::Worktrees;
use crate::by_session::Folder;
use crate::check::NamedChecks;
use crate::checkouts::Checkouts;
use crate::codex;
use crate::compactions::{self, Compactions};
use crate::event::{Event, What};
use crate::facts::{DerivedAs, Facts};
use crate::harness::{Around, Checkout, Harness, History, Parts, Sought};
use crate::kept::Keeping;
use crate::kept_facts::{KeptFacts, bring_up_to_date, is_gone};
use crate::logged::Log;
use crate::past::Of;
use crate::read;
use crate::time::{SessionTime, Timing};
use crate::tip::{Tip, tip_of_the_default_branch};
use crate::worked::Worked;

const SUBAGENTS_DIR: &str = "subagents";
pub(crate) const SUBAGENTS_FILE_PREFIX: &str = "agent-";

struct CodexSubagent {
    works_for: String,
    path: PathBuf,
}

#[derive(Clone)]
struct Transcript {
    path: PathBuf,
    written: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedTranscripts {
    pub session: String,
    pub own: PathBuf,
    pub of_its_subagents: Vec<PathBuf>,
}

impl OpenedTranscripts {
    pub(crate) fn at(session: &str, own: &Path) -> anyhow::Result<OpenedTranscripts> {
        Ok(OpenedTranscripts {
            session: session.to_owned(),
            own: own.to_path_buf(),
            of_its_subagents: below_its_own_folder(own)?,
        })
    }

    pub fn of_subagent(&self, id: &str) -> Option<&Path> {
        let name = format!("{SUBAGENTS_FILE_PREFIX}{id}");
        self.of_its_subagents
            .iter()
            .find(|path| path.file_stem().is_some_and(|stem| stem == name.as_str()))
            .map(PathBuf::as_path)
    }

    pub fn files(&self) -> impl Iterator<Item = &Path> {
        std::iter::once(&self.own)
            .chain(&self.of_its_subagents)
            .map(PathBuf::as_path)
    }
}

fn below_its_own_folder(own: &Path) -> std::io::Result<Vec<PathBuf>> {
    files_if_any(&own.with_extension("").join(SUBAGENTS_DIR))
}

fn files_if_any(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    match lane::transcript_files(folder) {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(Vec::new())
        }
        found => found,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundSession {
    pub transcripts: OpenedTranscripts,
    pub is_of_codex: bool,
    pub ran_in_a_lane: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnTime {
    pub last_event: Option<Timestamp>,
    pub seconds_without_long_gaps: u64,
    pub is_unsure: bool,
}

impl FoundSession {
    pub fn own_time(
        &self,
        named: &NamedChecks,
        replies_of_others: &HashSet<String>,
    ) -> anyhow::Result<OwnTime> {
        let SessionTime {
            last_event, time, ..
        } = match self.is_of_codex {
            true => time_in_codex(named, &self.transcripts.session, &self.transcripts.own)?,
            false => time_in(
                named,
                &self.transcripts,
                Counts::OnlyItsOwn(replies_of_others),
            )?,
        };
        Ok(OwnTime {
            last_event,
            seconds_without_long_gaps: u64::try_from(time.seconds_without_long_gaps)?,
            is_unsure: time.events_without_a_time > 0 || time.broken_lines > 0,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct NotRead {
    pub opened: usize,
    pub of_lanes: usize,
}

pub(crate) struct Written {
    pub session: String,
    pub files: Vec<PathBuf>,
    pub is_of_codex: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct TranscriptsRead {
    pub read: usize,
    pub known: usize,
}

pub struct Listed {
    pub sessions: Vec<Facts>,
    pub transcripts: TranscriptsRead,
    pub derived_another_way: usize,
}

struct OfOne {
    facts: Option<Facts>,
    was_opened: bool,
}

pub struct Sessions {
    state_dir: PathBuf,
    transcripts: BTreeMap<String, Transcript>,
    of_subagents: Vec<PathBuf>,
    codex_histories: BTreeMap<String, Transcript>,
    codex_subagents: BTreeMap<String, CodexSubagent>,
    log: Log,
    named: NamedChecks,
    forgotten: Forgotten,
    checkout: Option<Checkout>,
    work_trees_today: Vec<PathBuf>,
}

impl Sessions {
    pub fn find<S>(hand: &Hand<'_, S>, folders: &[PathBuf]) -> anyhow::Result<Sessions> {
        let checks = hand
            .operator_checks()
            .iter()
            .map(|check| check.run.command.clone());
        Sessions::of_checkout(hand.root(), hand.state_dir(), checks, folders)
    }

    pub(crate) fn of_checkout(
        root: anyhow::Result<&Path>,
        state_dir: &Path,
        checks: impl Iterator<Item = Vec<String>>,
        folders: &[PathBuf],
    ) -> anyhow::Result<Sessions> {
        let log = Log::open(state_dir)?;
        let named = NamedChecks::new(checks.chain(log.checks_offered.iter().cloned()));
        let mut found = Sessions {
            state_dir: state_dir.to_path_buf(),
            transcripts: BTreeMap::new(),
            of_subagents: Vec::new(),
            codex_histories: BTreeMap::new(),
            codex_subagents: BTreeMap::new(),
            log,
            named,
            forgotten: Forgotten::read(state_dir)?,
            checkout: None,
            work_trees_today: root.iter().map(|root| root.to_path_buf()).collect(),
        };
        for folder in folders {
            found.add_folder_of_any_app(folder)?;
        }
        let projects = lane::default_projects_dir().filter(|projects| projects.is_dir());
        let histories = lane::Codex::new("").sessions.filter(|dir| dir.is_dir());
        let checkout = match (&projects, &histories, root) {
            (Some(kept_in), _, root) => folders_of(root?, Some(state_dir), kept_in)?,
            (None, Some(kept_in), Ok(root)) => folders_of(root, Some(state_dir), kept_in)?,
            (None, _, _) => CheckoutFolders::default(),
        };
        for read in &checkout.read {
            found.add_folder(Path::new(&read.folder))?;
        }
        if let Some(projects) = projects {
            found.add_lanes(&projects)?;
        }
        if let Some(histories) = histories {
            found.add_codex_histories(&histories, &Worktrees::of(&checkout, state_dir))?;
        }
        found.work_trees_today.extend(
            (checkout.read.into_iter().map(|read| read.worktree))
                .chain(checkout.worktrees_without_transcripts)
                .chain(checkout.worktrees_in_the_state_dir)
                .map(PathBuf::from),
        );
        Ok(found)
    }

    pub fn with_harness<K: Keeping>(self, hand: &Hand<'_, impl Sized>) -> anyhow::Result<Sessions> {
        let parts = Parts::with(K::HARNESS)?;
        let checkout = Checkout::of(hand.root()?, parts, self.log.commits_started_at())?;
        Ok(Sessions {
            checkout: Some(checkout),
            ..self
        })
    }

    pub(crate) fn harness_since(
        &self,
        hand: &Hand<'_, ()>,
        since: Timestamp,
    ) -> anyhow::Result<History> {
        let (checkout, tip) = self.landed_on(hand)?;
        let seen = self.since(Some(since))?;
        let met: Vec<&Harness> = seen
            .sessions
            .iter()
            .filter_map(|facts| facts.harness.as_ref())
            .collect();
        Ok(History {
            sessions_derived_another_way: seen.derived_another_way,
            ..History::of(checkout, (&tip.reference, tip.shown_as), since, &met)?
        })
    }

    fn landed_on(&self, hand: &Hand<'_, impl Sized>) -> anyhow::Result<(&Checkout, Tip)> {
        let checkout = self
            .checkout
            .as_ref()
            .context("ask these sessions for their harness with with_harness first")?;
        let tip = tip_of_the_default_branch(hand, |args| checkout.git(args))?;
        Ok((checkout, tip))
    }

    pub fn around(
        &self,
        hand: &Hand<'_, impl Sized>,
        sought: Sought<'_>,
    ) -> anyhow::Result<Around> {
        let (checkout, tip) = self.landed_on(hand)?;
        let seen = self.since(Some(sought.since))?;
        let tip = (tip.reference.as_str(), tip.shown_as);
        Ok(Around {
            sessions_derived_another_way: seen.derived_another_way,
            ..Around::of(checkout, tip, sought, seen.sessions)?
        })
    }

    pub fn worked(&self, sessions: &BTreeSet<&str>) -> anyhow::Result<BTreeMap<String, Worked>> {
        let mut worked = BTreeMap::new();
        for found in self.transcripts_of(sessions)? {
            worked.insert(found.session.clone(), Worked::in_transcripts(&found)?);
        }
        for session in sessions {
            if !worked.contains_key(*session)
                && let Some(history) = self.codex_histories.get(*session)
            {
                let read = Worked::in_codex_history(&history.path)?;
                worked.insert((*session).to_owned(), read);
            }
        }
        Ok(worked)
    }

    pub fn session_of_job(&self, job: i64) -> Option<&str> {
        self.log.session_of_job(job)
    }

    fn met(&self, facts: &mut Facts, folder: Option<&Path>) -> anyhow::Result<()> {
        if let Some(checkout) = &self.checkout {
            let start = self.log.start_of(&facts.session, folder);
            let build = self.log.server_build_of(&facts.session);
            facts.harness = Some(checkout.met(start, build)?);
        }
        Ok(())
    }

    fn only_logged(&self, sessions: &[&str]) -> anyhow::Result<Vec<Facts>> {
        let mut logged = self.log.facts_of(sessions, &self.named)?;
        for facts in &mut logged {
            self.met(facts, None)?;
        }
        Ok(logged)
    }

    fn add_folder_of_any_app(&mut self, folder: &Path) -> anyhow::Result<()> {
        let mut of_claude_code = Vec::new();
        for path in lane::transcript_files(folder)? {
            match codex_meta_of(&path)? {
                Some(meta) if meta.is_of_a_subagent() => self.add_codex_subagent(&meta, path),
                Some(meta) => add_the_newer(&mut self.codex_histories, meta.id, path)?,
                None => of_claude_code.push(path),
            }
        }
        self.add_files(folder, of_claude_code)
    }

    fn add_codex_histories(
        &mut self,
        histories: &Path,
        worktrees: &Worktrees,
    ) -> anyhow::Result<()> {
        for path in files_if_any(histories)? {
            let Some(meta) = codex_meta_of(&path)? else {
                continue;
            };
            if meta.is_of_a_subagent() {
                self.add_codex_subagent(&meta, path);
            } else if self.log.has_a_lane_session(&meta.id) || worktrees.hold(&meta.cwd) {
                add_the_newer(&mut self.codex_histories, meta.id, path)?;
            }
        }
        Ok(())
    }

    fn add_codex_subagent(&mut self, meta: &codex::Meta, path: PathBuf) {
        if let Some(works_for) = meta.works_for() {
            let subagent = CodexSubagent {
                works_for: works_for.to_owned(),
                path,
            };
            self.codex_subagents.insert(meta.id.clone(), subagent);
        }
    }

    fn codex_session_of<'a>(&'a self, subagent: &'a CodexSubagent) -> &'a str {
        let mut session = subagent.works_for.as_str();
        for _ in &self.codex_subagents {
            match self.codex_subagents.get(session) {
                Some(above) => session = &above.works_for,
                None => break,
            }
        }
        session
    }

    fn files_of_codex_subagents(&self) -> BTreeMap<&str, Vec<PathBuf>> {
        let mut of_subagents: BTreeMap<&str, Vec<PathBuf>> = BTreeMap::new();
        for subagent in self.codex_subagents.values() {
            of_subagents
                .entry(self.codex_session_of(subagent))
                .or_default()
                .push(subagent.path.clone());
        }
        of_subagents
    }

    fn add_folder(&mut self, folder: &Path) -> anyhow::Result<()> {
        self.add_files(folder, lane::transcript_files(folder)?)
    }

    fn add_files(&mut self, folder: &Path, files: Vec<PathBuf>) -> anyhow::Result<()> {
        for path in files {
            let below = path.strip_prefix(folder).unwrap_or(&path);
            let of_a_subagent = below
                .components()
                .any(|part| part.as_os_str() == SUBAGENTS_DIR)
                || path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(SUBAGENTS_FILE_PREFIX));
            if of_a_subagent {
                self.of_subagents.push(path);
            } else {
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
        for path in paths {
            self.of_subagents.extend(below_its_own_folder(&path)?);
            self.add(path)?;
        }
        Ok(())
    }

    fn add(&mut self, path: PathBuf) -> anyhow::Result<()> {
        let Some(session) = path.file_stem().map(|stem| stem.to_string_lossy()) else {
            return Ok(());
        };
        add_the_newer(&mut self.transcripts, session.into_owned(), path)
    }

    pub(crate) fn that_wf_started(&self) -> impl Iterator<Item = (&str, Timestamp)> {
        self.log.lane_sessions_of_claude_code()
    }

    pub(crate) fn whose(&self, session: &str) -> Of {
        self.log.whose(session)
    }

    pub fn work_trees(&self) -> impl Iterator<Item = PathBuf> {
        self.work_trees_today
            .iter()
            .cloned()
            .chain(self.log.work_trees())
    }

    pub fn named_checks(&self) -> &NamedChecks {
        &self.named
    }

    pub(crate) fn recorded_checkouts(&self) -> CheckoutsThen {
        self.log.recorded_checkouts()
    }

    pub(crate) fn found(
        &self,
        of: impl Fn(&str) -> bool,
    ) -> anyhow::Result<Vec<OpenedTranscripts>> {
        self.found_asking(of, session_in_the_first_line)
    }

    pub(crate) fn found_asking(
        &self,
        of: impl Fn(&str) -> bool,
        mut whose_is: impl FnMut(&Path) -> anyhow::Result<Option<String>>,
    ) -> anyhow::Result<Vec<OpenedTranscripts>> {
        let mut of_subagents: BTreeMap<String, BTreeMap<OsString, PathBuf>> = BTreeMap::new();
        for path in &self.of_subagents {
            let session = match session_of_its_folder(path) {
                Some(session) => Some(session),
                None => whose_is(path)?,
            };
            if let Some((session, name)) = session.zip(path.file_name()) {
                of_subagents
                    .entry(session)
                    .or_default()
                    .insert(name.to_owned(), path.clone());
            }
        }
        Ok(self
            .transcripts
            .iter()
            .filter(|(session, _)| !self.forgotten.has(session) && of(session))
            .map(|(session, transcript)| OpenedTranscripts {
                session: session.clone(),
                own: transcript.path.clone(),
                of_its_subagents: of_subagents
                    .remove(session)
                    .unwrap_or_default()
                    .into_values()
                    .collect(),
            })
            .collect())
    }

    pub fn transcripts_of(
        &self,
        sessions: &BTreeSet<&str>,
    ) -> anyhow::Result<Vec<OpenedTranscripts>> {
        self.found(|session| sessions.contains(session))
    }

    pub fn opened(&self, since: Option<Timestamp>) -> anyhow::Result<Vec<OpenedTranscripts>> {
        written_since(
            self.found(|session| !self.log.has_a_lane_session(session))?,
            since,
        )
    }

    fn found_in_codex(&self, of: impl Fn(&str) -> bool) -> Vec<OpenedTranscripts> {
        let mut of_subagents = self.files_of_codex_subagents();
        self.codex_histories
            .iter()
            .filter(|(session, _)| !self.forgotten.has(session) && of(session))
            .map(|(session, history)| OpenedTranscripts {
                session: session.clone(),
                own: history.path.clone(),
                of_its_subagents: of_subagents.remove(session.as_str()).unwrap_or_default(),
            })
            .collect()
    }

    pub fn opened_in_codex(
        &self,
        since: Option<Timestamp>,
    ) -> anyhow::Result<Vec<OpenedTranscripts>> {
        written_since(
            self.found_in_codex(|session| !self.log.has_a_lane_session(session)),
            since,
        )
    }

    pub(crate) fn compactions_since(&self, since: Timestamp) -> anyhow::Result<Compactions> {
        let of_claude_code = written_since(self.found(|_| true)?, Some(since))?;
        let of_codex = self.found_in_codex(|session| !self.transcripts.contains_key(session));
        let of_codex = written_since(of_codex, Some(since))?;
        let checkouts = Checkouts::new(self.work_trees());
        let mut compactions = Compactions::default();
        for (app, found) in [(App::ClaudeCode, of_claude_code), (App::Codex, of_codex)] {
            for session in &found {
                let read = compactions::read(app, session, since, &self.named, &checkouts)?;
                compactions.add(read);
            }
        }
        Ok(compactions.in_order())
    }

    pub(crate) fn written_since(&self, since: Timestamp) -> anyhow::Result<Vec<Written>> {
        let of_claude_code = self.found(|_| true)?.into_iter().map(|found| Written {
            files: found.files().map(Path::to_path_buf).collect(),
            session: found.session,
            is_of_codex: false,
        });
        let mut of_subagents = self.files_of_codex_subagents();
        let of_codex = self
            .codex_histories
            .iter()
            .filter(|(session, _)| !self.forgotten.has(session))
            .map(|(session, own)| {
                let of_its_subagents = of_subagents.remove(session.as_str()).unwrap_or_default();
                Written {
                    session: session.clone(),
                    files: [vec![own.path.clone()], of_its_subagents].concat(),
                    is_of_codex: true,
                }
            });
        let mut written = Vec::new();
        for session in of_claude_code.chain(of_codex) {
            for path in &session.files {
                if written_at(path)? >= since {
                    written.push(session);
                    break;
                }
            }
        }
        Ok(written)
    }

    pub(crate) fn that_edited_and_are_gone(&self, since: Timestamp) -> anyhow::Result<usize> {
        let folder = Folder::<KeptFacts>::open(&self.state_dir)?;
        let mut gone = 0;
        for (session, kept) in folder.every()? {
            let edited = kept.facts.edits.is_none_or(|edits| edits > 0);
            let is_in_the_period = kept.facts.last_event.is_none_or(|last| last >= since);
            let is_asked_for = edited && is_in_the_period && !self.forgotten.has(&session);
            if is_asked_for && self.transcript_now(&session, Some(&kept))?.is_none() {
                gone += 1;
            }
        }
        Ok(gone)
    }

    fn known_only_from_kept_facts(&self, since: Timestamp) -> anyhow::Result<Vec<String>> {
        let folder = Folder::<KeptFacts>::open(&self.state_dir)?;
        let mut known = Vec::new();
        for (session, kept) in folder.every()? {
            if self.forgotten.has(&session) || self.transcript_of(&session).is_some() {
                continue;
            }
            let mut last_event = kept.facts.last_event;
            if let Some(elsewhere) = self.transcript_now(&session, Some(&kept))? {
                if elsewhere.written < since {
                    continue;
                }
                let now = bring_up_to_date(Some(kept), &session, &elsewhere.path, &self.named)?;
                last_event = now.map_or(last_event, |now| now.kept.facts.last_event);
            }
            if last_event.is_none_or(|last| last >= since) {
                known.push(session);
            }
        }
        Ok(known)
    }

    pub fn not_read_since(&self, since: Timestamp) -> anyhow::Result<NotRead> {
        let known = self.known_only_from_kept_facts(since)?;
        let mut not_read: BTreeSet<&str> = known.iter().map(String::as_str).collect();
        let of_lanes = self.log.lane_sessions_since(since);
        not_read.extend(of_lanes.filter(|session| self.transcript_of(session).is_none()));
        for session in self.forgotten.sessions() {
            if let Some(path) = self.transcript_of(session)
                && written_at(path)? >= since
            {
                not_read.insert(session);
            }
        }
        let (of_lanes, opened): (Vec<&str>, Vec<&str>) = not_read
            .into_iter()
            .partition(|session| self.log.has_a_lane_session(session));
        Ok(NotRead {
            opened: opened.len(),
            of_lanes: of_lanes.len() + self.log.lane_sessions_without_an_id_since(since),
        })
    }

    pub fn written_since_or_among(
        &self,
        since: Timestamp,
        among: &BTreeSet<&str>,
    ) -> anyhow::Result<Vec<FoundSession>> {
        let mut of_subagents = self.files_of_codex_subagents();
        let of_codex = self
            .codex_histories
            .iter()
            .filter(|(session, _)| {
                !self.forgotten.has(session) && !self.transcripts.contains_key(*session)
            })
            .map(|(session, own)| OpenedTranscripts {
                session: session.clone(),
                own: own.path.clone(),
                of_its_subagents: of_subagents.remove(session.as_str()).unwrap_or_default(),
            })
            .collect();
        let mut found = Vec::new();
        for (every, is_of_codex) in [(self.found(|_| true)?, false), (of_codex, true)] {
            for transcripts in every {
                if among.contains(transcripts.session.as_str())
                    || last_written(&transcripts)? >= since
                {
                    found.push(FoundSession {
                        ran_in_a_lane: self.log.has_a_lane_session(&transcripts.session),
                        transcripts,
                        is_of_codex,
                    });
                }
            }
        }
        Ok(found)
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

    pub fn opened_left_out_on_request(&self) -> usize {
        self.forgotten
            .sessions()
            .filter(|session| {
                self.transcript_of(session).is_some() && !self.log.has_a_lane_session(session)
            })
            .count()
    }

    pub(crate) fn knows(&self, session: &str) -> bool {
        self.transcript_of(session).is_some() || self.log.has_a_lane_session(session)
    }

    pub(crate) fn transcript_of(&self, session: &str) -> Option<&Path> {
        self.transcripts
            .get(session)
            .or_else(|| self.codex_histories.get(session))
            .map(|transcript| transcript.path.as_path())
    }

    pub(crate) fn facts(&self, session: &str) -> anyhow::Result<Option<Facts>> {
        let folder = Folder::<KeptFacts>::open(&self.state_dir)?;
        if Forgotten::read(&self.state_dir)?.has(session) {
            return Ok(None);
        }
        let known = folder.of(session);
        let transcript = self.transcript_now(session, known.as_ref())?;
        let path = transcript.as_ref().map(|found| found.path.as_path());
        match self.facts_of_one(&folder, session, known, path)?.facts {
            Some(facts) => Ok(Some(facts)),
            None => Ok(self.only_logged(&[session])?.pop()),
        }
    }

    pub fn since(&self, since: Option<Timestamp>) -> anyhow::Result<Listed> {
        let folder = Folder::<KeptFacts>::open(&self.state_dir)?;
        let forgotten = Forgotten::read(&self.state_dir)?;
        let mut kept = folder.every()?;
        let every: BTreeSet<String> = self
            .transcripts
            .keys()
            .chain(self.codex_histories.keys())
            .chain(kept.keys())
            .filter(|session| !forgotten.has(session))
            .cloned()
            .collect();
        let mut sessions = Vec::new();
        let mut transcripts = TranscriptsRead::default();
        let mut not_only_logged = BTreeSet::new();
        for session in &every {
            let known = kept.remove(session);
            let transcript = self.transcript_now(session, known.as_ref())?;
            if let Some(transcript) = &transcript {
                if since.is_some_and(|since| transcript.written < since) {
                    not_only_logged.insert(session.as_str());
                    continue;
                }
                transcripts.known += 1;
            }
            let path = transcript.as_ref().map(|found| found.path.as_path());
            let of_one = self.facts_of_one(&folder, session, known, path)?;
            transcripts.read += usize::from(of_one.was_opened);
            if let Some(facts) = of_one.facts {
                not_only_logged.insert(session.as_str());
                sessions.push(facts);
            }
        }
        if transcripts.read > 0 {
            tracing::info!(
                name: "session_facts.brought_up_to_date",
                read = transcripts.read,
                known = transcripts.known,
                "session_facts.brought_up_to_date"
            );
        }
        let only_logged: Vec<&str> = self
            .log
            .lane_sessions()
            .map(|(session, _)| session)
            .filter(|session| !not_only_logged.contains(session) && !forgotten.has(session))
            .collect();
        sessions.extend(self.only_logged(&only_logged)?);
        let seen_last = |facts: &Facts| facts.last_event.or(facts.first_event);
        sessions.retain(|facts| {
            seen_last(facts).is_none_or(|last| since.is_none_or(|since| last >= since))
        });
        sessions.sort_by_key(|facts| std::cmp::Reverse(seen_last(facts)));
        let derived_another_way = sessions
            .iter()
            .filter(|facts| self.was_derived_another_way(facts))
            .count();
        Ok(Listed {
            sessions,
            transcripts,
            derived_another_way,
        })
    }

    pub(crate) fn was_derived_another_way(&self, facts: &Facts) -> bool {
        facts.derived_as != DerivedAs::now(&self.named)
    }

    fn transcript_now(
        &self,
        session: &str,
        known: Option<&KeptFacts>,
    ) -> anyhow::Result<Option<Transcript>> {
        let found = self.transcripts.get(session);
        if let Some(found) = found.or_else(|| self.codex_histories.get(session)) {
            return Ok(Some(found.clone()));
        }
        let Some(path) = known.map(|known| &known.transcript) else {
            return Ok(None);
        };
        match std::fs::metadata(path) {
            Err(error) if is_gone(&error) => Ok(None),
            _ => Ok(Some(Transcript {
                path: path.clone(),
                written: written_at(path)?,
            })),
        }
    }

    fn facts_of_one(
        &self,
        folder: &Folder<KeptFacts>,
        session: &str,
        known: Option<KeptFacts>,
        transcript: Option<&Path>,
    ) -> anyhow::Result<OfOne> {
        let now = match transcript {
            Some(path) => bring_up_to_date(known.clone(), session, path, &self.named)?,
            None => None,
        };
        let was_opened = now.as_ref().is_some_and(|now| now.was_opened);
        let kept = match now {
            Some(now) => {
                if now.was_opened {
                    folder.keep(&now.kept)?;
                }
                Some(now.kept)
            }
            None => known.map(KeptFacts::of_a_deleted_transcript),
        };
        let facts = kept
            .map(|kept| {
                let mut facts = kept.facts;
                self.log.add_to(&mut facts);
                self.met(&mut facts, kept.started_in.as_deref())?;
                Ok::<_, anyhow::Error>(facts)
            })
            .transpose()?;
        Ok(OfOne { facts, was_opened })
    }

    pub(crate) fn time_of(&self, session: &str) -> anyhow::Result<Option<SessionTime>> {
        if self.forgotten.has(session) {
            return Ok(None);
        }
        if let Some(found) = self.found(|id| id == session)?.first() {
            return time_in(&self.named, found, Counts::All).map(Some);
        }
        let history = self.codex_histories.get(session);
        history
            .map(|history| time_in_codex(&self.named, session, &history.path))
            .transpose()
    }

    pub(crate) fn times_of_opened(&self, since: Timestamp) -> anyhow::Result<Vec<SessionTime>> {
        let mut times = Vec::new();
        for found in self.opened(Some(since))? {
            times.push(time_in(&self.named, &found, Counts::All)?);
        }
        for (session, history) in &self.codex_histories {
            let is_asked_for = history.written >= since
                && !self.forgotten.has(session)
                && !self.log.has_a_lane_session(session)
                && !self.transcripts.contains_key(session);
            if is_asked_for {
                times.push(time_in_codex(&self.named, session, &history.path)?);
            }
        }
        times.retain(|time| time.last_event.is_none_or(|last| last >= since));
        times.sort_by_key(|time| std::cmp::Reverse(time.last_event));
        Ok(times)
    }
}

#[derive(Clone, Copy)]
enum Counts<'a> {
    All,
    OnlyItsOwn(&'a HashSet<String>),
}

fn events_up_to_the_last_copied(
    path: &Path,
    replies_of_others: &HashSet<String>,
) -> anyhow::Result<usize> {
    if replies_of_others.is_empty() {
        return Ok(0);
    }
    let mut seen = 0;
    let mut up_to = 0;
    let mut in_a_copied_reply = false;
    let mut copied_calls = HashSet::new();
    read::read_also_without_a_time(BufReader::new(File::open(path)?), |_, event| {
        seen += 1;
        let is_copied = match event.what {
            What::Tokens { reply, .. } => {
                in_a_copied_reply = reply.is_some_and(|reply| replies_of_others.contains(&reply));
                in_a_copied_reply
            }
            What::Call { id, .. } if in_a_copied_reply => {
                copied_calls.extend(id);
                true
            }
            What::Answer { .. } => in_a_copied_reply,
            What::Result { call, .. } => call.is_some_and(|call| copied_calls.contains(&call)),
            _ => false,
        };
        if is_copied {
            up_to = seen;
        }
    })?;
    Ok(up_to)
}

fn time_in(
    named: &NamedChecks,
    found: &OpenedTranscripts,
    counts: Counts<'_>,
) -> anyhow::Result<SessionTime> {
    let mut timing = Timing::new(named);
    for path in found.files() {
        let cannot_read = || format!("cannot read the transcript {}", path.display());
        let lines = BufReader::new(File::open(path).with_context(cannot_read)?);
        let copied = match counts {
            Counts::All => 0,
            Counts::OnlyItsOwn(replies_of_others) => {
                events_up_to_the_last_copied(path, replies_of_others).with_context(cannot_read)?
            }
        };
        let mut seen = 0;
        let counts = |event: &Event| match counts {
            Counts::All => true,
            Counts::OnlyItsOwn(_) => !event.is_copied_from_another_session,
        };
        let lacks = read::read_also_without_a_time(lines, |at, event| {
            seen += 1;
            if seen > copied && counts(&event) {
                timing.take(at, event);
            }
        })
        .with_context(cannot_read)?;
        timing.has_read_a_file(lacks);
    }
    Ok(timing.divided(&found.session))
}

fn time_in_codex(named: &NamedChecks, session: &str, path: &Path) -> anyhow::Result<SessionTime> {
    let cannot_read = || format!("cannot read the transcript {}", path.display());
    let lines = BufReader::new(File::open(path).with_context(cannot_read)?);
    let mut timing = Timing::new(named);
    let lacks = codex::read_also_without_a_time(lines, |at, event| timing.take(at, event))
        .with_context(cannot_read)?;
    timing.has_read_a_file(lacks);
    Ok(timing.divided(session))
}

fn last_written(found: &OpenedTranscripts) -> anyhow::Result<Timestamp> {
    let mut last = written_at(&found.own)?;
    for path in &found.of_its_subagents {
        last = last.max(written_at(path)?);
    }
    Ok(last)
}

fn written_since(
    found: Vec<OpenedTranscripts>,
    since: Option<Timestamp>,
) -> anyhow::Result<Vec<OpenedTranscripts>> {
    let mut kept = Vec::new();
    for found in found {
        let last = last_written(&found)?;
        if since.is_none_or(|since| last >= since) {
            kept.push(found);
        }
    }
    Ok(kept)
}

fn add_the_newer(
    known: &mut BTreeMap<String, Transcript>,
    session: String,
    path: PathBuf,
) -> anyhow::Result<()> {
    let written = written_at(&path)?;
    let newer_is_known = known
        .get(&session)
        .is_some_and(|known| known.written >= written);
    if !newer_is_known {
        known.insert(session, Transcript { path, written });
    }
    Ok(())
}

fn codex_meta_of(path: &Path) -> anyhow::Result<Option<codex::Meta>> {
    codex::meta_of(path).with_context(|| format!("cannot read the transcript {}", path.display()))
}

fn written_at(path: &Path) -> anyhow::Result<Timestamp> {
    std::fs::metadata(path)
        .and_then(|about| about.modified())
        .map_err(anyhow::Error::from)
        .and_then(|written| Ok(Timestamp::try_from(written)?))
        .with_context(|| format!("cannot look at the transcript {}", path.display()))
}

pub(crate) fn session_that_started(subagent: &Path) -> anyhow::Result<Option<String>> {
    match session_of_its_folder(subagent) {
        Some(session) => Ok(Some(session)),
        None => session_in_the_first_line(subagent),
    }
}

fn session_of_its_folder(subagent: &Path) -> Option<String> {
    subagent
        .ancestors()
        .skip_while(|folder| folder.file_name().is_some_and(|name| name != SUBAGENTS_DIR))
        .nth(1)
        .and_then(Path::file_name)
        .map(|session| session.to_string_lossy().into_owned())
}

pub(crate) fn session_in_the_first_line(subagent: &Path) -> anyhow::Result<Option<String>> {
    let cannot_read = || format!("cannot read the transcript {}", subagent.display());
    let mut first = Vec::new();
    BufReader::new(File::open(subagent).with_context(cannot_read)?)
        .read_until(b'\n', &mut first)
        .with_context(cannot_read)?;
    Ok(serde_json::from_slice::<Value>(&first)
        .ok()
        .and_then(|line| Some(line["sessionId"].as_str()?.to_owned())))
}
