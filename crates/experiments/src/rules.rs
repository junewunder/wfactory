use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use machines::experiment::State;

use crate::fingerprint;
use crate::record::folded;
use crate::text::{Text, findings, texts};
use crate::{EarlierClosing, Id, MAX_FINDINGS, Problem, Record, Records};

pub struct Tree<'a> {
    pub at: &'a Records,
    pub files: &'a BTreeSet<Id>,
    pub records: &'a BTreeMap<Id, Record>,
}

impl Tree<'_> {
    pub fn problems(&self) -> Vec<Problem> {
        let mut problems = self.shared_names();
        problems.extend(self.missing_parents());
        problems.extend(self.parent_loops());
        problems.extend(self.replacements());
        problems.extend(self.conclusions());
        problems.extend(self.wrong_trial_counts());
        problems.extend(self.earlier_closings());
        problems.extend(self.changed_designs());
        problems.extend(self.overlong_texts());
        problems.extend(self.paths_outside_the_repo());
        problems
    }

    fn shared_names(&self) -> Vec<Problem> {
        let mut first_with: BTreeMap<String, Id> = BTreeMap::new();
        let mut shared = Vec::new();
        for (&id, record) in self.records {
            let mut own = BTreeSet::new();
            for name in record.names() {
                let folded = folded(name);
                if !own.insert(folded.clone()) {
                    continue;
                }
                let first = *first_with.entry(folded).or_insert(id);
                if first != id {
                    shared.push(Problem::SharedName {
                        path: self.at.path(id),
                        name: name.clone(),
                        first,
                    });
                }
            }
        }
        shared
    }

    fn parent(&self, id: Id) -> Option<Id> {
        Some(self.records.get(&id)?.parent.as_ref()?.id)
    }

    fn missing_parents(&self) -> Vec<Problem> {
        self.records
            .keys()
            .filter_map(|&id| {
                let parent = self.parent(id)?;
                (!self.files.contains(&parent)).then(|| Problem::NoParent {
                    path: self.at.path(id),
                    parent,
                })
            })
            .collect()
    }

    fn parent_loops(&self) -> Vec<Problem> {
        let mut walked = BTreeSet::new();
        let mut loops = Vec::new();
        for &start in self.records.keys() {
            let mut through = Vec::new();
            let mut at = Some(start);
            while let Some(id) = at.filter(|id| walked.insert(*id)) {
                through.push(id);
                at = self.parent(id);
            }
            let Some(again) = at else { continue };
            if let Some(from) = through.iter().position(|id| *id == again) {
                through.drain(..from);
                through.push(again);
                loops.push(Problem::ParentLoop {
                    path: self.at.path(again),
                    through,
                });
            }
        }
        loops
    }

    fn replacements(&self) -> Vec<Problem> {
        let mut first_to_replace: BTreeMap<Id, &Record> = BTreeMap::new();
        let mut refused = Vec::new();
        for (&id, record) in self.records {
            let Some(replaced) = record.replaces().and_then(|id| self.records.get(&id)) else {
                continue;
            };
            if replaced.status != State::Closed {
                refused.push(Problem::ReplacesUnclosed {
                    path: self.at.path(id),
                    title: replaced.title(),
                    status: replaced.status,
                });
            }
            if let Some(first) = first_to_replace.get(&replaced.id) {
                refused.push(Problem::ReplacedTwice {
                    path: self.at.path(id),
                    title: replaced.title(),
                    first: first.title(),
                });
            } else {
                first_to_replace.insert(replaced.id, record);
            }
        }
        refused
    }

    fn conclusions(&self) -> Vec<Problem> {
        self.records
            .iter()
            .filter_map(|(&id, record)| {
                let path = self.at.path(id);
                let status = record.status;
                if status == State::Closed {
                    let missing = unwritten(record);
                    (!missing.is_empty()).then_some(Problem::ClosedWithout { path, missing })
                } else {
                    let found = present(record);
                    (!found.is_empty()).then_some(Problem::ConcludedEarly {
                        path,
                        status,
                        found,
                    })
                }
            })
            .collect()
    }

    fn wrong_trial_counts(&self) -> Vec<Problem> {
        let mut wrong = Vec::new();
        for (&id, record) in self.records {
            let current = (&record.trial_counts, record.usage);
            let earlier = record
                .earlier_closings
                .iter()
                .map(|closing| (&closing.trial_counts, closing.usage));
            for (arms, usage) in std::iter::once(current).chain(earlier) {
                for counts in arms {
                    if !counts.adds_up() {
                        wrong.push(Problem::WrongTrialCount {
                            path: self.at.path(id),
                            counts: counts.clone(),
                        });
                    }
                }
                if let Some(usage) = usage
                    && !arms.is_empty()
                {
                    let total: u128 = arms.iter().map(|arm| arm.trials as u128).sum();
                    if total != usage.trials as u128 {
                        wrong.push(Problem::WrongUsageTotal {
                            path: self.at.path(id),
                            trials: usage.trials,
                            total,
                        });
                    }
                }
            }
        }
        wrong
    }

    fn earlier_closings(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        for (&id, record) in self.records {
            for (nth, earlier) in (1..).zip(&record.earlier_closings) {
                let missing = blank_in(earlier);
                if !missing.is_empty() {
                    problems.push(Problem::EarlierWithout {
                        path: self.at.path(id),
                        nth,
                        missing,
                    });
                }
            }
        }
        problems
    }

    fn changed_designs(&self) -> Vec<Problem> {
        self.records
            .iter()
            .filter_map(|(&id, record)| {
                let path = self.at.path(id);
                let title = record.title();
                match (record.status, &record.design_fingerprint) {
                    (State::Open, _) | (State::Closed, None) => None,
                    (State::Running, None) => Some(Problem::NoFingerprint { path, id, title }),
                    (status @ (State::Running | State::Closed), Some(started_with)) => {
                        (*started_with != fingerprint::of_design(record)).then_some(
                            Problem::DesignChanged {
                                path,
                                id,
                                title,
                                status,
                            },
                        )
                    }
                }
            })
            .collect()
    }

    fn overlong_texts(&self) -> Vec<Problem> {
        let mut overlong = Vec::new();
        for (&id, record) in self.records {
            for (field, findings) in findings(record) {
                let count = findings.len();
                if count > MAX_FINDINGS {
                    overlong.push(Problem::TooManyFindings {
                        path: self.at.path(id),
                        field,
                        count,
                    });
                }
            }
            overlong.extend(too_long(&self.at.path(id), texts(record)));
        }
        overlong
    }

    fn paths_outside_the_repo(&self) -> Vec<Problem> {
        self.records
            .iter()
            .flat_map(|(&id, record)| outside_the_repo(&self.at.path(id), texts(record)))
            .collect()
    }
}

pub fn too_long(path: &Path, texts: Vec<Text<'_>>) -> Vec<Problem> {
    texts
        .into_iter()
        .filter(|text| text.words() > text.max_words)
        .map(|text| Problem::TooLong {
            path: path.to_path_buf(),
            count: text.words(),
            limit: text.max_words,
            field: text.field,
        })
        .collect()
}

pub fn outside_the_repo(path: &Path, texts: Vec<Text<'_>>) -> Vec<Problem> {
    texts
        .into_iter()
        .map(|text| (text.paths_outside_the_repo(), text.field))
        .filter(|(found, _)| !found.is_empty())
        .map(|(found, field)| Problem::PathOutsideRepo {
            path: path.to_path_buf(),
            field,
            found,
        })
        .collect()
}

fn unwritten(record: &Record) -> Vec<&'static str> {
    let blank = |text: &Option<String>| text.as_ref().is_none_or(|text| text.trim().is_empty());
    let mut missing = named([
        record.outcome.is_none(),
        record.learned.iter().all(|text| text.trim().is_empty()),
        blank(&record.uncertain),
        blank(&record.next),
    ]);
    missing_counts(
        &mut missing,
        record.trial_counts.is_empty(),
        record.sessions_used,
        record.usage,
    );
    missing
}

fn missing_counts(
    missing: &mut Vec<&'static str>,
    empty: bool,
    sessions: Option<usize>,
    usage: Option<crate::UsageCount>,
) {
    if empty && sessions.is_none() && usage.is_none() {
        return;
    }
    if empty {
        missing.push("trial_counts");
    }
    if sessions.is_none() {
        missing.push("sessions_used");
    }
    if usage.is_none() {
        missing.push("usage");
    }
}

fn blank_in(earlier: &EarlierClosing) -> Vec<&'static str> {
    let blank = |text: &String| text.trim().is_empty();
    let mut missing = [
        ("learned", earlier.learned.iter().all(blank)),
        ("uncertain", blank(&earlier.uncertain)),
        ("next", blank(&earlier.next)),
        ("reopening_evidence", blank(&earlier.reopening_evidence)),
    ]
    .into_iter()
    .filter_map(|(name, is)| is.then_some(name))
    .collect();
    missing_counts(
        &mut missing,
        earlier.trial_counts.is_empty(),
        earlier.sessions_used,
        earlier.usage,
    );
    missing
}

fn present(record: &Record) -> Vec<&'static str> {
    let mut fields = named([
        record.outcome.is_some(),
        !record.learned.is_empty(),
        record.uncertain.is_some(),
        record.next.is_some(),
    ]);
    if record.usage.is_some() {
        fields.push("usage");
    }
    if record.sessions_used.is_some() {
        fields.push("sessions_used");
    }
    if record.too_easy.is_some() {
        fields.push("too_easy");
    }
    if !record.trial_counts.is_empty() {
        fields.push("trial_counts");
    }
    fields
}

fn named(which: [bool; 4]) -> Vec<&'static str> {
    ["outcome", "learned", "uncertain", "next"]
        .into_iter()
        .zip(which)
        .filter_map(|(name, is)| is.then_some(name))
        .collect()
}
