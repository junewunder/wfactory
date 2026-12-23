use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use machines::Machine;
use machines::experiment::{Event, State};

use crate::closing::{refuse_forgetting, refuse_unclosing, set_aside};
use crate::counts::{arm_totals, distinct_sessions};
use crate::design::{lacks, listed};
use crate::fingerprint;
use crate::lineage::refuse_link;
use crate::record::folded;
use crate::rules::Tree;
use crate::{
    Closing, Design, Found, Goal, Id, Lack, Lineage, Outcome, Parent, Problem, Problems, Record,
    Relation, Trial,
};

pub const DIRECTORY: &str = "experiments";
const EXTENSION: &str = "toml";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the {0} is blank: say it in words")]
    Blank(&'static str),
    #[error(
        "cannot close {id}: missing or blank: {}: give each in words, also to say that nothing is uncertain or that nothing follows", flags.join(", ")
    )]
    Unsaid { id: Id, flags: Vec<&'static str> },
    #[error(
        "cannot reopen {0}: missing or blank: --evidence: say what new evidence puts its closing in doubt"
    )]
    NoEvidence(Id),
    #[error(
        "cannot {event} {id}: the record would lose or alter what an earlier closing said: keep its earlier_closings as they are, and reopen it with Records::reopen, which adds the current closing to them"
    )]
    Forgotten { id: Id, event: Event },
    #[error("{0:?} is no outcome: write one of {choices}", choices = Outcome::choices())]
    BadOutcome(String),
    #[error(
        "the finding {0:?} spans lines: give each finding on one line, with a --learned of its own"
    )]
    FindingSpansLines(String),
    #[error("the name {0:?} spans lines: give it on one line")]
    NameSpansLines(String),
    #[error(
        "{holder} {} the name {name:?}: choose a name no experiment has used. If this follows from {holder}, relate to it instead: give experiment new or experiment relate one of --extends {id}, --reproduces {id}, --contradicts {id} and --replaces {id}",
        if *former { "once had" } else { "has" }
    )]
    NameTaken {
        name: String,
        holder: String,
        id: Id,
        former: bool,
    },
    #[error("{0} already has that name: give experiment rename a different one")]
    SameName(String),
    #[error(
        "{title} already {relation} {parent}: give experiment relate another experiment or another relation"
    )]
    SameLink {
        title: String,
        relation: Relation,
        parent: Id,
    },
    #[error(
        "{title} would be its own ancestor, by the parents {}: choose an experiment that does not follow from it, or first relate one of these to another", through.join(" -> ")
    )]
    Loop { title: String, through: Vec<String> },
    #[error(
        "{title} is {status}, and only a closed experiment can be replaced: close it first with experiment close {id}"
    )]
    ReplacesUnclosed {
        title: String,
        id: Id,
        status: State,
    },
    #[error(
        "{first} already replaces {title}, and at most one experiment can: replace {first} instead once it is closed, or choose --extends, --reproduces or --contradicts"
    )]
    AlreadyReplaced { title: String, first: String },
    #[error("there is no experiment {id}: {} does not exist, and experiment list shows the ones there are", path.display())]
    Missing { id: Id, path: PathBuf },
    #[error(transparent)]
    Problems(#[from] Problems),
    #[error("cannot write {id} as TOML: {why}")]
    Unwritten { id: Id, why: toml::ser::Error },
    #[error("{id}: {why}")]
    Refused { id: Id, why: machines::Illegal },
    #[error(
        "{title} cannot start before its design is stated. Give each of these to experiment start, or write it in the record: {}",
        listed(lacks)
    )]
    Undesigned { title: String, lacks: Vec<Lack> },
    #[error("cannot {doing} {}: {why}", path.display())]
    Io {
        doing: &'static str,
        path: PathBuf,
        why: std::io::Error,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct New {
    pub name: String,
    pub question: String,
    pub goal: Goal,
    pub parent: Option<Parent>,
}

impl New {
    fn check(&self) -> Result<(), Error> {
        check_name(&self.name)?;
        refuse_blank("question", &self.question)
    }

    fn record(&self, id: Id) -> Record {
        Record {
            id,
            name: self.name.trim().to_owned(),
            former_names: Vec::new(),
            status: State::INITIAL,
            goal: self.goal.clone(),
            question: self.question.trim().to_owned(),
            baseline: None,
            change: None,
            friction: None,
            cases: Vec::new(),
            session_budget: None,
            stop_rule: None,
            outcome: None,
            learned: Vec::new(),
            uncertain: None,
            next: None,
            trial_counts: Vec::new(),
            sessions_used: None,
            design_fingerprint: None,
            earlier_closings: Vec::new(),
            parent: self.parent.clone(),
            arms: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Records {
    directory: PathBuf,
}

impl Records {
    pub fn of_checkout(root: &Path) -> Records {
        Records {
            directory: root.join(DIRECTORY),
        }
    }

    pub fn path(&self, id: Id) -> PathBuf {
        self.directory.join(format!("{id}.{EXTENSION}"))
    }

    pub fn create(&self, new: &New) -> Result<Record, Error> {
        new.check()?;
        loop {
            let records = self.load()?;
            let id = records
                .last_key_value()
                .map_or(Id::FIRST, |(last, _)| last.next());
            let record = new.record(id);
            refuse_taken(&records, &record)?;
            if let Some(parent) = &record.parent {
                self.refuse_link(&records, &record, parent)?;
            }
            self.check_with(records, &record)?;
            std::fs::create_dir_all(&self.directory)
                .map_err(|why| io("create", &self.directory, why))?;
            let path = self.path(id);
            match self.written(&record)?.persist_noclobber(&path) {
                Ok(_) => {
                    tracing::info!(name: "experiment.created", id = %id, goal = %record.goal, "experiment.created");
                    return Ok(record);
                }
                Err(taken) if taken.error.kind() == ErrorKind::AlreadyExists => {}
                Err(failed) => return Err(io("write", &path, failed.error)),
            }
        }
    }

    pub fn all(&self) -> Result<Vec<Record>, Problems> {
        Ok(self.load()?.into_values().collect())
    }

    pub fn read(&self, id: Id) -> Result<Record, Error> {
        self.load()?.remove(&id).ok_or_else(|| self.missing(id))
    }

    pub fn find(&self, words: &str) -> Result<Vec<Found>, Error> {
        refuse_blank("search", words)?;
        Ok(crate::find::find(self.all()?, words))
    }

    pub fn rename(&self, id: Id, name: &str) -> Result<Record, Error> {
        check_name(name)?;
        let records = self.load()?;
        let kept = records.get(&id).ok_or_else(|| self.missing(id))?;
        let mut record = kept.clone();
        let from = std::mem::replace(&mut record.name, name.trim().to_owned());
        if from == record.name {
            return Err(Error::SameName(record.title()));
        }
        record.former_names.push(from.clone());
        refuse_taken(&records, &record)?;
        self.check_with(records, &record)?;
        self.replace(&record)?;
        tracing::info!(name: "experiment.renamed", id = %id, from, to = record.name, "experiment.renamed");
        Ok(record)
    }

    pub fn lineage(&self, id: Id) -> Result<Lineage, Error> {
        Lineage::of(&self.load()?, id).ok_or_else(|| self.missing(id))
    }

    pub fn relate(&self, id: Id, parent: Parent) -> Result<Record, Error> {
        let records = self.load()?;
        let kept = records.get(&id).ok_or_else(|| self.missing(id))?;
        if kept.parent.as_ref() == Some(&parent) {
            return Err(Error::SameLink {
                title: kept.title(),
                relation: parent.relation,
                parent: parent.id,
            });
        }
        self.refuse_link(&records, kept, &parent)?;
        let mut record = kept.clone();
        record.parent = Some(parent.clone());
        self.check_with(records, &record)?;
        self.replace(&record)?;
        tracing::info!(name: "experiment.related", id = %id, relation = %parent.relation, parent = %parent.id, "experiment.related");
        Ok(record)
    }

    fn refuse_link(
        &self,
        records: &BTreeMap<Id, Record>,
        child: &Record,
        link: &Parent,
    ) -> Result<(), Error> {
        if !records.contains_key(&link.id) {
            return Err(self.missing(link.id));
        }
        refuse_link(records, child, link)
    }

    pub fn close(&self, id: Id, closing: &Closing, trials: &[Trial]) -> Result<Record, Error> {
        let mut record = self.read(id)?;
        after(&record, Event::Close)?;
        closing.fill(&mut record)?;
        record.trial_counts = arm_totals(trials);
        record.sessions_used = (!trials.is_empty()).then(|| distinct_sessions(trials));
        self.transition(record, Event::Close)
    }

    pub fn reopen(&self, id: Id, evidence: &str) -> Result<Record, Error> {
        let mut record = self.read(id)?;
        after(&record, Event::Reopen)?;
        if evidence.trim().is_empty() {
            return Err(Error::NoEvidence(id));
        }
        set_aside(&mut record, evidence);
        self.transition(record, Event::Reopen)
    }

    pub fn start(&self, id: Id, design: Design) -> Result<Record, Error> {
        let mut record = self.read(id)?;
        after(&record, Event::Start)?;
        let lacks = design.write_to(&mut record);
        refuse_undesigned(&record, lacks)?;
        self.transition(record, Event::Start)
    }

    pub fn transition(&self, mut record: Record, event: Event) -> Result<Record, Error> {
        let id = record.id;
        let records = self.load()?;
        let kept = records.get(&id).ok_or_else(|| self.missing(id))?;
        let from = kept.status;
        let to = after(kept, event)?;
        refuse_forgetting(kept, &record, event)?;
        match event {
            Event::Start => refuse_undesigned(&record, lacks(&record))?,
            Event::Close => refuse_unclosing(&record)?,
            Event::Reopen => {}
        }
        record.design_fingerprint = match (from, event) {
            (_, Event::Start) => Some(fingerprint::of_design(&record)),
            (State::Open, Event::Close) | (_, Event::Reopen) => None,
            (_, Event::Close) => kept.design_fingerprint.clone(),
        };
        record.status = to;
        self.check_with(records, &record)?;
        self.replace(&record)?;
        tracing::info!(
            name: "transition",
            machine = State::NAME,
            id = %id,
            from = %from,
            event = %event,
            to = %to,
            "transition"
        );
        Ok(record)
    }

    fn replace(&self, record: &Record) -> Result<(), Error> {
        let path = self.path(record.id);
        self.written(record)?
            .persist(&path)
            .map_err(|failed| io("write", &path, failed.error))?;
        Ok(())
    }

    fn missing(&self, id: Id) -> Error {
        Error::Missing {
            id,
            path: self.path(id),
        }
    }

    fn load(&self) -> Result<BTreeMap<Id, Record>, Problems> {
        let mut problems = Vec::new();
        let files = self.files(&mut problems);
        let mut records = BTreeMap::new();
        for &id in &files {
            match self.parsed(id) {
                Ok(record) => {
                    if record.id != id {
                        problems.push(Problem::OtherId {
                            path: self.path(id),
                            says: record.id,
                        });
                    }
                    records.insert(id, record);
                }
                Err(problem) => problems.push(problem),
            }
        }
        self.check(&files, &records, problems)?;
        Ok(records)
    }

    fn check_with(
        &self,
        mut records: BTreeMap<Id, Record>,
        record: &Record,
    ) -> Result<(), Problems> {
        records.insert(record.id, record.clone());
        let files = records.keys().copied().collect();
        self.check(&files, &records, Vec::new())
    }

    fn check(
        &self,
        files: &BTreeSet<Id>,
        records: &BTreeMap<Id, Record>,
        mut problems: Vec<Problem>,
    ) -> Result<(), Problems> {
        let tree = Tree {
            at: self,
            files,
            records,
        };
        problems.extend(tree.problems());
        if problems.is_empty() {
            Ok(())
        } else {
            Err(Problems(problems))
        }
    }

    fn files(&self, problems: &mut Vec<Problem>) -> BTreeSet<Id> {
        let unreadable = |why| Problem::Unreadable {
            path: self.directory.clone(),
            why,
        };
        let mut ids = BTreeSet::new();
        let entries = match std::fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(why) if why.kind() == ErrorKind::NotFound => return ids,
            Err(why) => {
                problems.push(unreadable(why));
                return ids;
            }
        };
        for entry in entries {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(why) => {
                    problems.push(unreadable(why));
                    continue;
                }
            };
            if path.extension().is_none_or(|found| found != EXTENSION) {
                continue;
            }
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            match stem.parse() {
                Ok(id) => {
                    ids.insert(id);
                }
                Err(why) => problems.push(Problem::BadFileName { path, why }),
            }
        }
        ids
    }

    fn parsed(&self, id: Id) -> Result<Record, Problem> {
        let path = self.path(id);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(why) => return Err(Problem::Unreadable { path, why }),
        };
        toml::from_str(&text).map_err(|why| Problem::Unparsed {
            path,
            why: Box::new(why),
        })
    }

    fn written(&self, record: &Record) -> Result<tempfile::NamedTempFile, Error> {
        let text = toml::to_string_pretty(record)
            .map_err(|why| Error::Unwritten { id: record.id, why })?;
        let write = || {
            let mut file = tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o666))
                .tempfile_in(&self.directory)?;
            file.write_all(text.as_bytes())?;
            Ok(file)
        };
        write().map_err(|why| io("write in", &self.directory, why))
    }
}

fn refuse_blank(field: &'static str, text: &str) -> Result<(), Error> {
    if text.trim().is_empty() {
        return Err(Error::Blank(field));
    }
    Ok(())
}

fn check_name(name: &str) -> Result<(), Error> {
    refuse_blank("name", name)?;
    if name.contains(['\n', '\r']) {
        return Err(Error::NameSpansLines(name.to_owned()));
    }
    Ok(())
}

fn refuse_taken(records: &BTreeMap<Id, Record>, wanting: &Record) -> Result<(), Error> {
    let wanted = folded(&wanting.name);
    let holder = records
        .values()
        .filter(|record| record.id != wanting.id)
        .find(|record| record.names().any(|name| folded(name) == wanted));
    match holder {
        None => Ok(()),
        Some(holder) => Err(Error::NameTaken {
            name: wanting.name.clone(),
            holder: holder.title(),
            id: holder.id,
            former: folded(&holder.name) != wanted,
        }),
    }
}

fn after(record: &Record, event: Event) -> Result<State, Error> {
    machines::step(record.status, event).map_err(|why| Error::Refused { id: record.id, why })
}

fn refuse_undesigned(record: &Record, lacks: Vec<Lack>) -> Result<(), Error> {
    if lacks.is_empty() {
        return Ok(());
    }
    Err(Error::Undesigned {
        title: record.title(),
        lacks,
    })
}

fn io(doing: &'static str, path: &Path, why: std::io::Error) -> Error {
    Error::Io {
        doing,
        path: path.to_path_buf(),
        why,
    }
}
