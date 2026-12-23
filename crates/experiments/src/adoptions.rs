use std::path::{Path, PathBuf};

use crate::decisions::{Decided, Decisions};
use crate::{Adoption, AdoptionId, DefaultArm, Error, Id, Problems, Record, Retirement, Scope};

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
    pub retired_by: Option<Retirement>,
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
    fn of(adoption: &Adoption, decided: &Decided) -> Adopted {
        Adopted {
            adoption: adoption.clone(),
            evidence: decided.cited(&adoption.evidence),
            retired_by: decided.retirement_of(adoption.id()).cloned(),
        }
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
                tracing::info!(name: "experiment.adopted", id = %id, evidence = evidence.join(" "), "experiment.adopted");
                return Ok(Adopted::of(&adoption, &decided));
            }
        }
    }
}
