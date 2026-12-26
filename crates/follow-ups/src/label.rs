use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};
use jiff::Timestamp;
use machines::Machine;
use machines::follow_up_label::{Event, State};
use serde::{Deserialize, Serialize};

use crate::kept::{FOLDER, LABELS_FILE, RECORDS_FILE, lock, read_labels, read_records, write};
use crate::rule::Rule;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum By {
    Agent,
    Person,
}

impl By {
    pub fn of_this_command() -> By {
        match wf::set_by_an_agent_app(|name| std::env::var_os(name)) {
            Some(_) => By::Agent,
            None => By::Person,
        }
    }

    fn labels(self) -> Event {
        match self {
            By::Agent => Event::AgentLabels,
            By::Person => Event::PersonLabels,
        }
    }

    fn state(self) -> State {
        match self {
            By::Agent => State::ByAgent,
            By::Person => State::ByPerson,
        }
    }

    pub fn in_words(self) -> &'static str {
        match self {
            By::Agent => "an agent",
            By::Person => "a person",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Kind {
    Correction { rule: Rule },
    NewRequest,
    Answer,
    Other,
}

impl Kind {
    pub fn in_words(&self) -> String {
        match self {
            Kind::Correction { rule } => format!("correction: {rule}"),
            Kind::NewRequest => String::from("new request"),
            Kind::Answer => String::from("answer"),
            Kind::Other => String::from("other"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub id: String,
    pub session: Option<String>,
    pub at: Option<Timestamp>,
    pub by: By,
    #[serde(flatten)]
    pub kind: Kind,
}

#[derive(Deserialize)]
struct Labelled {
    id: String,
    session: Option<String>,
    at: Option<Timestamp>,
}

pub struct Labels {
    path: PathBuf,
    by_id: BTreeMap<String, Label>,
}

impl Labels {
    pub fn read(state_dir: &Path) -> anyhow::Result<Labels> {
        let path = state_dir.join(FOLDER).join(LABELS_FILE);
        let mut by_id = BTreeMap::new();
        read_labels(&path, |label: Label, _| {
            by_id.insert(label.id.clone(), label);
            Ok(())
        })?;
        Ok(Labels { path, by_id })
    }

    pub fn of(&self, id: &str) -> Option<&Label> {
        self.by_id.get(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Label> {
        self.by_id.values()
    }

    fn change(&mut self, label: Label) -> anyhow::Result<()> {
        let from = self
            .of(&label.id)
            .map_or(State::INITIAL, |label| label.by.state());
        let event = label.by.labels();
        let Ok(to) = machines::step(from, event) else {
            bail!(
                "a person labelled {}, and an agent does not change that: ask the person to run this in a terminal of their own",
                label.id
            );
        };
        let id = label.id.clone();
        self.by_id.insert(id.clone(), label);
        self.write()?;
        tracing::info!(
            name: "follow_up_label.moved",
            machine = State::NAME,
            id,
            from = %from,
            event = %event,
            to = %to,
            "follow_up_label.moved"
        );
        Ok(())
    }

    fn write(&self) -> anyhow::Result<()> {
        let mut lines = Vec::new();
        for label in self.iter() {
            serde_json::to_writer(&mut lines, label)?;
            lines.push(b'\n');
        }
        write(&self.path, &lines)
    }
}

pub fn label(state_dir: &Path, id: &str, kind: Kind, by: By) -> anyhow::Result<Label> {
    let folder = state_dir.join(FOLDER);
    ensure!(
        folder.try_exists()?,
        "no follow-up is kept here yet: follow-ups collect reads them from transcripts"
    );
    let _locked_folder = lock(&folder)?;
    let mut found = None;
    read_records(&folder.join(RECORDS_FILE), |record: Labelled, _| {
        if record.id == id {
            found = Some(record);
        }
        Ok(())
    })?;
    let record = found
        .with_context(|| format!("no follow-up {id} is kept: follow-ups next shows whole ids"))?;
    let label = Label {
        id: record.id,
        session: record.session,
        at: record.at,
        by,
        kind,
    };
    Labels::read(state_dir)?.change(label.clone())?;
    Ok(label)
}

pub fn merge(state_dir: &Path, from: &Rule, into: &Rule, by: By) -> anyhow::Result<usize> {
    ensure!(from != into, "both are the same rule: nothing to merge");
    let folder = state_dir.join(FOLDER);
    let _locked_folder = folder.try_exists()?.then(|| lock(&folder)).transpose()?;
    let mut labels = Labels::read(state_dir)?;
    for rule in [from, into] {
        ensure!(
            labels.iter().any(
                |label| matches!(&label.kind, Kind::Correction { rule: given } if given == rule)
            ),
            "no correction has the rule {:?}: give both word for word as follow-ups rules prints them",
            rule.to_string()
        );
    }
    let mut merged = 0;
    for label in labels.by_id.values_mut() {
        let Kind::Correction { rule } = &mut label.kind else {
            continue;
        };
        if rule != from {
            continue;
        }
        ensure!(
            label.by.state().on(by.labels()).is_some(),
            "a person gave the first rule, and an agent does not change that: merge the other way around, or ask the person to run this in a terminal of their own"
        );
        *rule = into.clone();
        merged += 1;
    }
    labels.write()?;
    tracing::info!(name: "follow_ups.rules_merged", labels = merged, "follow_ups.rules_merged");
    Ok(merged)
}
