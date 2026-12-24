use std::path::{Path, PathBuf};

use crate::decisions::{Decided, Decisions};
use crate::{
    Adoption, AdoptionId, DefaultArm, Due, Error, Goal, Id, Problems, Record, Retirement,
    Rewording, Scope,
};

pub const ADOPTIONS_DIRECTORY: &str = "experiments/adoptions";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAdoption {
    pub title: String,
    pub scope: Vec<Scope>,
    pub replaces: String,
    pub evidence: Vec<Id>,
    pub issue: Option<Goal>,
    pub reopen_when: String,
    pub rewords: Vec<Rewording>,
    pub default_arm: Option<DefaultArm>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adopted {
    pub adoption: Adoption,
    pub evidence: Vec<Record>,
    pub retired_by: Option<Retirement>,
    pub due: Vec<Due>,
}

#[derive(Debug, Clone)]
pub struct Adoptions {
    decisions: Decisions,
}

impl NewAdoption {
    fn adoption(&self, id: AdoptionId) -> Adoption {
        Adoption {
            id,
            title: self.title.trim().to_owned(),
            replaces: self.replaces.trim().to_owned(),
            evidence: self.evidence.clone(),
            issue: self.issue.clone(),
            reopen_when: self.reopen_when.trim().to_owned(),
            scope: self.scope.clone(),
            rewords: self.rewords.clone(),
            default_arm: self.default_arm.as_ref().map(|arm| DefaultArm {
                fingerprint_before: arm.fingerprint_before.trim().to_owned(),
                fingerprint_after: arm.fingerprint_after.trim().to_owned(),
            }),
        }
    }
}

impl Adopted {
    fn of(adoption: &Adoption, decided: &Decided) -> Adopted {
        let evidence = decided.cited(&adoption.evidence);
        let retired_by = decided.retirement_of(adoption.id()).cloned();
        let due = if retired_by.is_some() {
            Vec::new()
        } else {
            evidence
                .iter()
                .flat_map(|record| Due::from_evidence(record, &decided.experiments.records))
                .collect()
        };
        Adopted {
            adoption: adoption.clone(),
            evidence,
            retired_by,
            due,
        }
    }

    pub fn is_due(&self) -> bool {
        !self.due.is_empty()
    }
}

impl Adoptions {
    pub fn of_checkout(root: &Path) -> Adoptions {
        Adoptions {
            decisions: Decisions::of_checkout(root),
        }
    }

    pub fn path(&self, id: AdoptionId) -> PathBuf {
        self.decisions.adoptions.path(id)
    }

    pub fn all(&self) -> Result<Vec<Adopted>, Problems> {
        let decided = self.decisions.load()?;
        Ok(decided
            .adoptions
            .records
            .values()
            .map(|adoption| Adopted::of(adoption, &decided))
            .collect())
    }

    pub fn resting_on(&self, experiment: Id) -> Result<Vec<Adopted>, Problems> {
        let mut decided = self.decisions.read();
        Problems::none_in(decided.take_problems_of_files())?;
        Ok(decided
            .adoptions
            .records
            .values()
            .filter(|adoption| adoption.evidence.contains(&experiment))
            .map(|adoption| Adopted::of(adoption, &decided))
            .collect())
    }

    pub fn adopt(&self, new: &NewAdoption) -> Result<Adopted, Error> {
        loop {
            let decided = self.decisions.load()?;
            let id = decided
                .adoptions
                .ids
                .last()
                .map_or(AdoptionId::FIRST, |last| last.next());
            let adoption = new.adoption(id);
            Problems::none_in(self.decisions.problems_of_new_adoption(&adoption, &decided))
                .map_err(Error::Unadopted)?;
            if self.decisions.adoptions.add_unless_taken(&adoption)? {
                let evidence: Vec<String> = adoption.evidence.iter().map(Id::to_string).collect();
                let issue = adoption.issue.as_ref().map(ToString::to_string);
                tracing::info!(name: "experiment.adopted", id = %id, evidence = evidence.join(" "), issue, "experiment.adopted");
                return Ok(Adopted::of(&adoption, &decided));
            }
        }
    }
}
