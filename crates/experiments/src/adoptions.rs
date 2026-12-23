use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use machines::experiment::State;

use crate::files::{Files, Loaded};
use crate::rules::{outside_the_repo, too_long};
use crate::text::{SCOPE_TEXT_MAX_WORDS, texts_of_adoption};
use crate::{
    Adoption, AdoptionId, DefaultArm, Error, Id, Outcome, Problem, Problems, Record, Records, Scope,
};

pub const ADOPTIONS_DIRECTORY: &str = "experiments/adoptions";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAdoption {
    pub title: String,
    pub scope: Vec<Scope>,
    pub replaces: String,
    pub evidence: Vec<Id>,
    pub reopen_when: String,
    pub default_arm: Option<DefaultArm>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adopted {
    pub adoption: Adoption,
    pub evidence: Vec<Record>,
}

#[derive(Debug, Clone)]
pub struct Adoptions {
    root: PathBuf,
    files: Files<Adoption>,
    experiments: Records,
}

impl NewAdoption {
    fn adoption(&self, id: AdoptionId) -> Adoption {
        Adoption {
            id,
            title: self.title.trim().to_owned(),
            replaces: self.replaces.trim().to_owned(),
            evidence: self.evidence.clone(),
            reopen_when: self.reopen_when.trim().to_owned(),
            scope: self.scope.clone(),
            default_arm: self.default_arm.as_ref().map(|arm| DefaultArm {
                fingerprint_before: arm.fingerprint_before.trim().to_owned(),
                fingerprint_after: arm.fingerprint_after.trim().to_owned(),
            }),
        }
    }
}

impl Adopted {
    fn of(adoption: Adoption, experiments: &BTreeMap<Id, Record>) -> Adopted {
        Adopted {
            evidence: adoption
                .evidence
                .iter()
                .filter_map(|id| experiments.get(id).cloned())
                .collect(),
            adoption,
        }
    }
}

impl Adoptions {
    pub fn of_checkout(root: &Path) -> Adoptions {
        Adoptions {
            root: root.to_path_buf(),
            files: Files::in_directory(root.join(ADOPTIONS_DIRECTORY)),
            experiments: Records::of_checkout(root),
        }
    }

    pub fn path(&self, id: AdoptionId) -> PathBuf {
        self.files.path(id)
    }

    pub fn all(&self) -> Result<Vec<Adopted>, Problems> {
        let (adoptions, experiments) = self.load()?;
        Ok(adoptions
            .into_values()
            .map(|adoption| Adopted::of(adoption, &experiments.records))
            .collect())
    }

    pub fn adopt(&self, new: &NewAdoption) -> Result<Adopted, Error> {
        loop {
            let (adoptions, experiments) = self.load()?;
            let id = adoptions
                .last_key_value()
                .map_or(AdoptionId::FIRST, |(last, _)| last.next());
            let adoption = new.adoption(id);
            Problems::none_in(self.problems(self.path(id), &adoption, &experiments, is_settled))
                .map_err(Error::Unadopted)?;
            if self.files.add_unless_taken(&adoption)? {
                let evidence: Vec<String> = adoption.evidence.iter().map(Id::to_string).collect();
                tracing::info!(name: "experiment.adopted", id = %id, evidence = evidence.join(" "), "experiment.adopted");
                return Ok(Adopted::of(adoption, &experiments.records));
            }
        }
    }

    fn load(&self) -> Result<(BTreeMap<AdoptionId, Adoption>, Loaded<Record>), Problems> {
        let mut experiments = self.experiments.loaded();
        let adoptions = self.files.load();
        let mut problems = std::mem::take(&mut experiments.problems);
        problems.extend(adoptions.problems);
        for (&id, adoption) in &adoptions.records {
            problems.extend(self.problems(self.path(id), adoption, &experiments, was_ever_settled));
        }
        Problems::none_in(problems)?;
        Ok((adoptions.records, experiments))
    }

    fn problems(
        &self,
        path: PathBuf,
        adoption: &Adoption,
        experiments: &Loaded<Record>,
        is_fit: fn(&Record) -> bool,
    ) -> Vec<Problem> {
        let mut problems = Vec::new();
        let missing = adoption.unstated();
        if !missing.is_empty() {
            problems.push(Problem::Unstated {
                path: path.clone(),
                missing,
            });
        }
        if adoption.title.contains(['\n', '\r']) {
            problems.push(Problem::TitleSpansLines { path: path.clone() });
        }
        problems.extend(too_long(&path, texts_of_adoption(adoption)));
        problems.extend(outside_the_repo(&path, texts_of_adoption(adoption)));
        problems.extend(
            adoption
                .evidence
                .iter()
                .filter_map(|&id| unfit_evidence(&path, id, experiments, is_fit)),
        );
        problems.extend(
            adoption
                .scope
                .iter()
                .filter_map(|scope| self.unfit_scope(&path, scope)),
        );
        if let Some(arm) = &adoption.default_arm
            && arm.fingerprint_before == arm.fingerprint_after
        {
            problems.push(Problem::SameArm { path });
        }
        problems
    }

    fn unfit_scope(&self, path: &Path, scope: &Scope) -> Option<Problem> {
        if scope.path.trim().is_empty() {
            return None;
        }
        let path = path.to_path_buf();
        let at = scope.path.clone();
        if !scope.is_from_the_root() {
            return Some(Problem::ScopeNotFromRoot { path, scope: at });
        }
        let scoped = self.root.join(&scope.path);
        match scoped.try_exists() {
            Ok(true) => {}
            Ok(false) => return Some(Problem::NoScope { path, scope: at }),
            Err(why) => {
                return Some(Problem::UnreadableScope {
                    path,
                    scope: at,
                    why,
                });
            }
        }
        let text = scope.text.as_ref()?;
        let count = text.split_whitespace().count();
        if count > SCOPE_TEXT_MAX_WORDS {
            return Some(Problem::LongScopeText {
                path,
                scope: at,
                count,
            });
        }
        match std::fs::read_to_string(&scoped) {
            Ok(held) if held.contains(text) => None,
            Ok(_) => Some(Problem::NoScopeText {
                path,
                scope: at,
                text: text.clone(),
            }),
            Err(why) => Some(Problem::UnreadableScope {
                path,
                scope: at,
                why,
            }),
        }
    }
}

fn unfit_evidence(
    path: &Path,
    id: Id,
    experiments: &Loaded<Record>,
    is_fit: fn(&Record) -> bool,
) -> Option<Problem> {
    let path = path.to_path_buf();
    if !experiments.ids.contains(&id) {
        return Some(Problem::NoEvidence { path, evidence: id });
    }
    let record = experiments.records.get(&id)?;
    (!is_fit(record)).then(|| Problem::UnsettledEvidence {
        path,
        title: record.title(),
        standing: record.standing(),
    })
}

fn is_settled(record: &Record) -> bool {
    record.status() == State::Closed && record.outcome.is_some_and(settles)
}

fn was_ever_settled(record: &Record) -> bool {
    is_settled(record)
        || record
            .earlier_closings
            .iter()
            .any(|earlier| settles(earlier.outcome))
}

fn settles(outcome: Outcome) -> bool {
    matches!(outcome, Outcome::Supported | Outcome::Refuted)
}
