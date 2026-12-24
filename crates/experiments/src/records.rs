use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use machines::Machine;
use machines::experiment::{Event, State};

use crate::closing::{refuse_forgetting, refuse_unclosing, set_aside};
use crate::counts::{arm_totals, distinct_sessions};
use crate::design::{lacks, listed};
use crate::files::{Files, Loaded};
use crate::fingerprint;
use crate::lineage::{refuse_link, refuse_untold_friction};
use crate::record::folded;
use crate::rules::Tree;
use crate::{
    ASK_AGAIN, Closing, Design, Found, Goal, Id, Lack, Lineage, MIGRATIONS_DIRECTORY, Outcome,
    Parent, Problems, Record, Relation, RouteSide, Slug, TooEasy, Trial,
};

pub const DIRECTORY: &str = "experiments";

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
    #[error("cannot close {title} as {outcome}, because its cases were {why}. {ASK_AGAIN}")]
    TooEasy {
        title: String,
        outcome: Outcome,
        why: TooEasy,
    },
    #[error("{0:?} is no outcome: write one of {choices}", choices = Outcome::choices())]
    BadOutcome(String),
    #[error(
        "the finding {0:?} spans lines: give each finding on one line, with a --learned of its own"
    )]
    FindingSpansLines(String),
    #[error("the name {0:?} spans lines: give it on one line")]
    NameSpansLines(String),
    #[error(
        "{holder} {} the name {name:?}: choose a name no experiment has used. If this follows from {holder}, relate to it instead: give experiment new or experiment relate one of {}",
        if *former { "once had" } else { "has" },
        relations_to(*id)
    )]
    NameTaken {
        name: String,
        holder: String,
        id: Id,
        former: bool,
    },
    #[error(
        "{first} already targets {friction}, and this experiment does not follow from it: say how the two relate, by giving experiment new one of {}, or the same flag with an experiment that follows from {id}",
        relations_to(*id)
    )]
    FrictionTaken {
        friction: String,
        first: String,
        id: Id,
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
    #[error("wrote no adoption, because the gate would refuse it:\n{0}")]
    Unadopted(Problems),
    #[error("wrote no retirement, because the gate would refuse it:\n{0}")]
    Unretired(Problems),
    #[error(
        "there is no migration {slug}: {} does not exist. {}", path.display(),
        if titles.is_empty() { String::from("This checkout has none") } else { format!("There are: {}", titles.join(", ")) }
    )]
    NoMigration {
        slug: Slug,
        path: PathBuf,
        titles: Vec<String>,
    },
    #[error(
        "{title} does not list the route {route}, and what was proved for another route says nothing about it: add it on the old side in {MIGRATIONS_DIRECTORY}/{slug}.toml, as a [[route]] with name = \"{route}\", authoritative = \"old\" and what would advance it in advance_when"
    )]
    UnlistedRoute {
        title: String,
        slug: Slug,
        route: Slug,
    },
    #[error(
        "{title} has the route {route} on the {side} side already, and one move leads only to the other: {why}"
    )]
    RouteStays {
        title: String,
        route: Slug,
        side: RouteSide,
        why: machines::Illegal,
    },
    #[error(
        "cannot advance the route {route} of {migration} by {evidence}, which is {standing}: only an experiment closed as supported moves a route, so give one that proved this route, or close this one as supported first if that is how it came out"
    )]
    Unproved {
        migration: String,
        route: Slug,
        evidence: String,
        standing: String,
    },
    #[error("moved no route, because the gate would refuse it:\n{0}")]
    Unmoved(Problems),
    #[error("cannot edit {}: {why}", path.display())]
    Unedited {
        path: PathBuf,
        why: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("cannot write {id} as TOML: {why}")]
    Unwritten { id: String, why: toml::ser::Error },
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
    pub targets: Option<Targeted>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Targeted {
    pub friction: String,
    pub baseline: String,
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
            baseline: self.targets.as_ref().map(|it| it.baseline.clone()),
            change: None,
            friction: self.targets.as_ref().map(|it| it.friction.clone()),
            cases: Vec::new(),
            session_budget: None,
            stop_rule: None,
            outcome: None,
            learned: Vec::new(),
            uncertain: None,
            next: None,
            trial_counts: Vec::new(),
            sessions_used: None,
            usage: None,
            too_easy: None,
            design_fingerprint: None,
            earlier_closings: Vec::new(),
            parent: self.parent.clone(),
            arms: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Records {
    files: Files<Record>,
}

impl Records {
    pub fn of_checkout(root: &Path) -> Records {
        Records {
            files: Files::in_directory(root.join(DIRECTORY)),
        }
    }

    pub fn path(&self, id: Id) -> PathBuf {
        self.files.path(id)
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
            refuse_untold_friction(&records, &record)?;
            self.check_with(records, &record)?;
            if self.files.add_unless_taken(&record)? {
                tracing::info!(name: "experiment.created", id = %id, goal = %record.goal, friction = record.friction.as_deref(), "experiment.created");
                return Ok(record);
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
        self.files.replace(&record)?;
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
        self.files.replace(&record)?;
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
        record.usage = (!trials.is_empty()).then(|| crate::UsageCount::of(trials));
        record.sessions_used = (!trials.is_empty()).then(|| distinct_sessions(trials));
        record.too_easy = record
            .compare(trials)
            .ok()
            .and_then(|comparison| comparison.too_easy());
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
        self.files.replace(&record)?;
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

    fn missing(&self, id: Id) -> Error {
        Error::Missing {
            id,
            path: self.path(id),
        }
    }

    fn load(&self) -> Result<BTreeMap<Id, Record>, Problems> {
        self.loaded().sound()
    }

    pub(crate) fn loaded(&self) -> Loaded<Record> {
        let mut loaded = self.files.load();
        let tree = Tree {
            at: self,
            files: &loaded.ids,
            records: &loaded.records,
        };
        let problems = tree.problems();
        loaded.problems.extend(problems);
        loaded
    }

    fn check_with(
        &self,
        mut records: BTreeMap<Id, Record>,
        record: &Record,
    ) -> Result<(), Problems> {
        records.insert(record.id, record.clone());
        let tree = Tree {
            at: self,
            files: &records.keys().copied().collect(),
            records: &records,
        };
        Problems::none_in(tree.problems())
    }
}

fn relations_to(id: Id) -> String {
    format!("--extends {id}, --reproduces {id}, --contradicts {id} and --replaces {id}")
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
