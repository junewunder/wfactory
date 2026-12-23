use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::change::write;
use crate::seeded::{Names, Random};
use crate::{Change, ChangeId, Edit, Error, Kind, Meeting};

const CHECK_FILE: &str = "check.sh";
const COMMON: &str = "common";
const COMMON_TERMS: [&str; 4] = ["path", "stone", "water", "wood"];
const SETTINGS_IN_A_FILE: usize = 12;
const SETTINGS_AT_AN_END: usize = 3;
const SMALLEST_NEW_SETTING: usize = 1000;

pub const CHECK: [&str; 2] = ["sh", CHECK_FILE];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub seed: u64,
    pub independent: usize,
    pub merging_pairs: usize,
    pub conflicting_pairs: usize,
    pub chain_lengths: Vec<usize>,
    pub breaking_pairs: usize,
    pub crowds: Vec<usize>,
}

#[derive(Debug, Clone, Copy)]
enum Group {
    Independent,
    MergingPair,
    ConflictingPair,
    BreakingPair,
    Chain { length: usize },
    Crowd { size: usize },
}

impl Group {
    fn size(self) -> usize {
        match self {
            Group::Independent => 1,
            Group::MergingPair | Group::ConflictingPair | Group::BreakingPair => 2,
            Group::Chain { length } => length,
            Group::Crowd { size } => size,
        }
    }
}

impl Plan {
    fn groups(&self) -> Vec<Group> {
        let mut groups = vec![Group::Independent; self.independent];
        groups.extend(vec![Group::MergingPair; self.merging_pairs]);
        groups.extend(vec![Group::ConflictingPair; self.conflicting_pairs]);
        groups.extend(vec![Group::BreakingPair; self.breaking_pairs]);
        groups.extend(
            self.chain_lengths
                .iter()
                .map(|length| Group::Chain { length: *length }),
        );
        groups.extend(self.crowds.iter().map(|size| Group::Crowd { size: *size }));
        groups
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub(crate) base: BTreeMap<String, String>,
    changes: Vec<Change>,
    repairs: BTreeMap<ChangeId, Edit>,
}

impl Script {
    pub fn generate(plan: &Plan) -> Script {
        let mut random = Random::seeded(plan.seed);
        let names = Names::shuffled_by(&mut random);
        let groups = plan.groups();
        let mut turns: Vec<usize> = groups
            .iter()
            .enumerate()
            .flat_map(|(at, group)| vec![at; group.size()])
            .collect();
        random.shuffle(&mut turns);
        let mut ids = vec![Vec::new(); groups.len()];
        for (turn, group) in turns.iter().enumerate() {
            ids[*group].push(ChangeId(format!("c{:03}", turn + 1)));
        }
        let mut writer = Writer {
            random,
            names,
            base: BTreeMap::new(),
            repairs: BTreeMap::new(),
        };
        writer.common_files();
        let mut written: Vec<_> = groups
            .iter()
            .zip(&ids)
            .map(|(group, ids)| writer.changes_of(*group, ids).into_iter())
            .collect();
        let changes = turns
            .iter()
            .filter_map(|group| written[*group].next())
            .collect();
        Script {
            base: writer.base,
            changes,
            repairs: writer.repairs,
        }
    }

    pub fn changes(&self) -> &[Change] {
        &self.changes
    }

    pub fn change(&self, id: &ChangeId) -> Option<&Change> {
        self.changes.iter().find(|change| change.id == *id)
    }

    pub fn settle(&self, tree: &Path, one: &ChangeId, other: &ChangeId) -> Result<(), Error> {
        let in_conflict = Kind::SameFile {
            with: other.clone(),
            meeting: Meeting::Conflicts,
        };
        if self
            .change(one)
            .is_none_or(|change| change.kind != in_conflict)
        {
            return Err(Error::NoConflict {
                one: one.clone(),
                other: other.clone(),
            });
        }
        let pair: Vec<&Change> = self
            .changes
            .iter()
            .filter(|change| change.id == *one || change.id == *other)
            .collect();
        let edited: BTreeSet<&str> = pair
            .iter()
            .flat_map(|change| &change.edits)
            .map(Edit::path)
            .collect();
        for path in edited {
            if let Some(text) = self.base.get(path) {
                write(&tree.join(path), text)?;
            }
        }
        pair.iter().try_for_each(|change| change.apply(tree))
    }

    pub fn repair(&self, tree: &Path, id: &ChangeId) -> Result<(), Error> {
        self.repairs
            .get(id)
            .ok_or_else(|| Error::NoRepair { change: id.clone() })?
            .apply(tree)
    }
}

struct Writer {
    random: Random,
    names: Names,
    base: BTreeMap<String, String>,
    repairs: BTreeMap<ChangeId, Edit>,
}

impl Writer {
    fn common_files(&mut self) {
        self.base
            .insert(CHECK_FILE.to_owned(), include_str!("check.sh").to_owned());
        self.base.insert(
            format!("pages/{COMMON}.page"),
            format!("title The first page\nlisted {COMMON}\n"),
        );
        self.base.insert(list_file(COMMON), item(COMMON) + "\n");
        self.base.insert(
            terms_file(COMMON),
            COMMON_TERMS.map(|term| define(term) + "\n").concat(),
        );
        self.settings(COMMON);
    }

    fn settings(&mut self, name: &str) -> Vec<String> {
        let lines: Vec<String> = (1..=SETTINGS_IN_A_FILE)
            .map(|key| setting(key, self.random.below(SMALLEST_NEW_SETTING)))
            .collect();
        self.base
            .insert(settings_file(name), lines.join("\n") + "\n");
        lines
    }

    fn changes_of(&mut self, group: Group, ids: &[ChangeId]) -> Vec<Change> {
        match (group, ids) {
            (Group::Independent, _) => ids.iter().map(|id| self.independent(id)).collect(),
            (Group::Chain { .. }, _) => self.chain(ids),
            (Group::Crowd { .. }, _) => self.crowd(ids),
            (Group::MergingPair, [one, other]) => self.merging_pair(one, other).into(),
            (Group::ConflictingPair, [one, other]) => self.conflicting_pair(one, other).into(),
            (Group::BreakingPair, [one, other]) => self.breaking_pair(one, other).into(),
            (Group::MergingPair | Group::ConflictingPair | Group::BreakingPair, _) => Vec::new(),
        }
    }

    fn independent(&mut self, id: &ChangeId) -> Change {
        let name = self.names.next();
        let term = COMMON_TERMS[self.random.below(COMMON_TERMS.len())];
        let title = format!("Add a page on {name}");
        Change {
            id: id.clone(),
            kind: Kind::Independent,
            edits: vec![page(id, &title, &uses(term))],
            title,
        }
    }

    fn chain(&mut self, ids: &[ChangeId]) -> Vec<Change> {
        let name = self.names.next();
        let mut before: Option<(ChangeId, String)> = None;
        let mut changes = Vec::new();
        for (id, step) in ids.iter().zip(1..) {
            let title = format!("Add step {step} of {name}");
            let needs = before.as_ref().map_or_else(
                || uses(COMMON_TERMS[0]),
                |(id, title)| format!("needs {id} {title}"),
            );
            changes.push(Change {
                id: id.clone(),
                title: title.clone(),
                kind: Kind::Chained {
                    after: before.map(|(id, _)| id),
                },
                edits: vec![page(id, &title, &needs)],
            });
            before = Some((id.clone(), title));
        }
        changes
    }

    fn merging_pair(&mut self, one: &ChangeId, other: &ChangeId) -> [Change; 2] {
        let name = self.names.next();
        let lines = self.settings(&name);
        let near_top = self.random.below(SETTINGS_AT_AN_END);
        let near_end = SETTINGS_IN_A_FILE - 1 - self.random.below(SETTINGS_AT_AN_END);
        [(one, other, near_top), (other, one, near_end)].map(|(id, with, line)| {
            let key = line + 1;
            let value = SMALLEST_NEW_SETTING + self.random.below(SMALLEST_NEW_SETTING);
            Change {
                id: id.clone(),
                title: format!("Raise limit {key} of {name}"),
                kind: Kind::SameFile {
                    with: with.clone(),
                    meeting: Meeting::Merges,
                },
                edits: vec![Edit::ReplaceLine {
                    path: settings_file(&name),
                    old: lines[line].clone(),
                    new: setting(key, value),
                }],
            }
        })
    }

    fn conflicting_pair(&mut self, one: &ChangeId, other: &ChangeId) -> [Change; 2] {
        let list = self.names.next();
        self.base.insert(list_file(&list), item(COMMON) + "\n");
        [(one, other), (other, one)].map(|(id, with)| {
            let title = format!("List a page on {} in {list}", self.names.next());
            Change {
                id: id.clone(),
                kind: Kind::SameFile {
                    with: with.clone(),
                    meeting: Meeting::Conflicts,
                },
                edits: vec![
                    page(id, &title, &format!("listed {list}")),
                    Edit::AppendLine {
                        path: list_file(&list),
                        line: item(id.as_str()),
                    },
                ],
                title,
            }
        })
    }

    fn crowd(&mut self, ids: &[ChangeId]) -> Vec<Change> {
        let name = self.names.next();
        self.settings(&name);
        ids.iter()
            .zip(SETTINGS_IN_A_FILE + 1..)
            .map(|(id, key)| Change {
                id: id.clone(),
                title: format!("Add limit {key} to {name}"),
                kind: Kind::Crowd {
                    with: ids.iter().filter(|other| *other != id).cloned().collect(),
                },
                edits: vec![Edit::AppendLine {
                    path: settings_file(&name),
                    line: setting(key, self.random.below(SMALLEST_NEW_SETTING)),
                }],
            })
            .collect()
    }

    fn breaking_pair(&mut self, one: &ChangeId, other: &ChangeId) -> [Change; 2] {
        let old = self.names.next();
        let new = self.names.next();
        self.base.insert(terms_file(&old), define(&old) + "\n");
        let renames_first = self.random.below(2) == 0;
        let (renaming, using) = if renames_first {
            (one, other)
        } else {
            (other, one)
        };
        let kind = |with: &ChangeId| Kind::Breaks { with: with.clone() };
        let repair = Edit::ReplaceLine {
            path: page_file(using),
            old: uses(&old),
            new: uses(&new),
        };
        for id in [one, other] {
            self.repairs.insert(id.clone(), repair.clone());
        }
        let use_title = format!("Add a page that uses {old}");
        let rename = Change {
            id: renaming.clone(),
            title: format!("Rename {old} to {new}"),
            kind: kind(using),
            edits: vec![Edit::ReplaceLine {
                path: terms_file(&old),
                old: define(&old),
                new: define(&new),
            }],
        };
        let use_old = Change {
            id: using.clone(),
            kind: kind(renaming),
            edits: vec![page(using, &use_title, &uses(&old))],
            title: use_title,
        };
        if renames_first {
            [rename, use_old]
        } else {
            [use_old, rename]
        }
    }
}

fn page(id: &ChangeId, title: &str, line: &str) -> Edit {
    Edit::Write {
        path: page_file(id),
        text: format!("title {title}\n{line}\n"),
    }
}

fn page_file(id: &ChangeId) -> String {
    format!("pages/{id}.page")
}

fn list_file(name: &str) -> String {
    format!("lists/{name}.list")
}

fn terms_file(name: &str) -> String {
    format!("terms/{name}.terms")
}

fn settings_file(name: &str) -> String {
    format!("settings/{name}.conf")
}

fn item(page: &str) -> String {
    format!("item {page}")
}

fn define(term: &str) -> String {
    format!("define {term}")
}

fn uses(term: &str) -> String {
    format!("uses {term}")
}

fn setting(key: usize, value: usize) -> String {
    format!("limit-{key} = {value}")
}
