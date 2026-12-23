use std::collections::BTreeMap;

use machines::experiment::State;

use crate::records::Error;
use crate::{Id, Parent, Record, Relation};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lineage {
    pub ancestors: Vec<Record>,
    pub record: Record,
    pub children: Vec<Record>,
}

impl Lineage {
    pub(crate) fn of(records: &BTreeMap<Id, Record>, id: Id) -> Option<Lineage> {
        let mut ancestors = upwards(records, id);
        ancestors.reverse();
        let record = ancestors.pop()?.clone();
        Some(Lineage {
            ancestors: ancestors.into_iter().cloned().collect(),
            record,
            children: records
                .values()
                .filter(|child| child.parent.as_ref().is_some_and(|parent| parent.id == id))
                .cloned()
                .collect(),
        })
    }

    pub fn replacement(&self) -> Option<&Record> {
        replacement(&self.children, self.record.id)
    }
}

pub fn replacement<'a>(
    records: impl IntoIterator<Item = &'a Record>,
    replaced: Id,
) -> Option<&'a Record> {
    records
        .into_iter()
        .find(|record| record.replaces() == Some(replaced))
}

pub(crate) fn refuse_link(
    records: &BTreeMap<Id, Record>,
    child: &Record,
    link: &Parent,
) -> Result<(), Error> {
    let above = upwards(records, link.id);
    let Some(parent) = above.first() else {
        return Ok(());
    };
    if let Some(end) = above.iter().position(|record| record.id == child.id) {
        let through = std::iter::once(child)
            .chain(above.iter().take(end + 1).copied())
            .map(Record::title)
            .collect();
        return Err(Error::Loop {
            title: child.title(),
            through,
        });
    }
    if link.relation != Relation::Replaces {
        return Ok(());
    }
    if parent.status != State::Closed {
        return Err(Error::ReplacesUnclosed {
            title: parent.title(),
            id: parent.id,
            status: parent.status,
        });
    }
    let others = records.values().filter(|record| record.id != child.id);
    match replacement(others, parent.id) {
        None => Ok(()),
        Some(first) => Err(Error::AlreadyReplaced {
            title: parent.title(),
            first: first.title(),
        }),
    }
}

pub(crate) fn refuse_untold_friction(
    records: &BTreeMap<Id, Record>,
    new: &Record,
) -> Result<(), Error> {
    let targets_it = |record: &Record| record.friction == new.friction;
    let Some(friction) = &new.friction else {
        return Ok(());
    };
    let Some(first) = records.values().find(|record| targets_it(record)) else {
        return Ok(());
    };
    let above = new.parent.as_ref().map(|link| upwards(records, link.id));
    if above.into_iter().flatten().any(targets_it) {
        return Ok(());
    }
    Err(Error::FrictionTaken {
        friction: friction.clone(),
        first: first.title(),
        id: first.id,
    })
}

fn upwards(records: &BTreeMap<Id, Record>, from: Id) -> Vec<&Record> {
    std::iter::successors(records.get(&from), |record| {
        records.get(&record.parent.as_ref()?.id)
    })
    .collect()
}
