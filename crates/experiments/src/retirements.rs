use std::path::{Path, PathBuf};

use crate::decisions::{Decided, Decisions};
use crate::{Adoption, Error, Id, Problems, Record, Retirement, RetirementId, Retires, Rewording};

pub const RETIREMENTS_DIRECTORY: &str = "experiments/retirements";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRetirement {
    pub title: String,
    pub retires: Retires,
    pub evidence: Vec<Id>,
    pub observed: Option<String>,
    pub return_when: String,
    pub rewords: Vec<Rewording>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retired {
    pub retirement: Retirement,
    pub adoption: Option<Adoption>,
    pub evidence: Vec<Record>,
}

#[derive(Debug, Clone)]
pub struct Retirements {
    decisions: Decisions,
}

impl NewRetirement {
    fn retirement(&self, id: RetirementId) -> Retirement {
        Retirement {
            id,
            title: self.title.trim().to_owned(),
            evidence: self.evidence.clone(),
            observed: self.observed.as_ref().map(|text| text.trim().to_owned()),
            return_when: self.return_when.trim().to_owned(),
            retires: self.retires.clone(),
            rewords: self.rewords.clone(),
        }
    }
}

impl Retired {
    fn of(retirement: &Retirement, decided: &Decided) -> Retired {
        Retired {
            retirement: retirement.clone(),
            adoption: retirement
                .adoption()
                .and_then(|id| decided.adoptions.records.get(&id).cloned()),
            evidence: decided.cited(&retirement.evidence),
        }
    }
}

impl Retirements {
    pub fn of_checkout(root: &Path) -> Retirements {
        Retirements {
            decisions: Decisions::of_checkout(root),
        }
    }

    pub fn path(&self, id: RetirementId) -> PathBuf {
        self.decisions.retirements.path(id)
    }

    pub fn all(&self) -> Result<Vec<Retired>, Problems> {
        let decided = self.decisions.load()?;
        Ok(decided
            .retirements
            .records
            .values()
            .map(|retirement| Retired::of(retirement, &decided))
            .collect())
    }

    pub fn retire(&self, new: &NewRetirement) -> Result<Retired, Error> {
        loop {
            let mut decided = self.decisions.read();
            let id = decided
                .retirements
                .ids
                .last()
                .map_or(RetirementId::FIRST, |last| last.next());
            let retirement = new.retirement(id);
            Problems::none_in(
                self.decisions
                    .problems_of_new_retirement(&retirement, &decided),
            )
            .map_err(Error::Unretired)?;
            decided.retirements.records.insert(id, retirement.clone());
            let decided = self.decisions.sound(decided)?;
            if self.decisions.retirements.add_unless_taken(&retirement)? {
                let evidence: Vec<String> = retirement.evidence.iter().map(Id::to_string).collect();
                let adoption = retirement.adoption().map(|id| id.to_string());
                tracing::info!(name: "experiment.retired", id = %id, evidence = evidence.join(" "), adoption, "experiment.retired");
                return Ok(Retired::of(&retirement, &decided));
            }
        }
    }
}
