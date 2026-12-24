use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use machines::experiment::State;

use crate::files::{Files, Loaded};
use crate::migrations::{LoadedMigrations, MigrationFiles};
use crate::rules::{outside_the_repo, too_long};
use crate::text::{SCOPE_TEXT_MAX_WORDS, Text, texts_of_adoption, texts_of_retirement};
use crate::{
    ADOPTIONS_DIRECTORY, Adoption, AdoptionId, Id, Migration, Outcome, Problem, Problems,
    RETIREMENTS_DIRECTORY, Record, Records, Retirement, RetirementId, Retires, Scope,
};

#[derive(Debug, Clone)]
pub struct Decisions {
    root: PathBuf,
    pub experiments: Records,
    pub adoptions: Files<Adoption>,
    pub retirements: Files<Retirement>,
    pub migrations: MigrationFiles,
}

pub struct Decided {
    pub experiments: Loaded<Record>,
    pub adoptions: Loaded<Adoption>,
    pub retirements: Loaded<Retirement>,
    pub migrations: LoadedMigrations,
}

#[derive(Clone, Copy)]
struct Fitness {
    fits: fn(&Record) -> bool,
    otherwise: &'static str,
}

const ADOPT_LATER: &str = "adopt once this one has such an outcome";
const SAY_WHAT_WAS_OBSERVED: &str = "say in observed what was seen instead";

impl Decided {
    pub fn take_problems_of_files(&mut self) -> Vec<Problem> {
        let mut problems = std::mem::take(&mut self.experiments.problems);
        problems.append(&mut self.adoptions.problems);
        problems.append(&mut self.retirements.problems);
        problems
    }

    pub fn cited(&self, evidence: &[Id]) -> Vec<Record> {
        evidence
            .iter()
            .filter_map(|id| self.experiments.records.get(id).cloned())
            .collect()
    }

    pub fn retirement_of(&self, adoption: AdoptionId) -> Option<&Retirement> {
        self.retirements
            .records
            .values()
            .find(|retirement| retirement.adoption() == Some(adoption))
    }

    pub fn retirement_that_removes(&self, path: &str) -> Option<&Retirement> {
        self.retirements
            .records
            .values()
            .find(|retirement| match &retirement.retires {
                Retires::Scope(scope) => scope.removes(path),
                Retires::Adoption(_) => false,
            })
    }

    pub fn migrations_that_need(&self, scope: &Scope) -> impl Iterator<Item = &Migration> {
        self.migrations.migrations.values().filter(|migration| {
            scope.removes(&migration.old.path) && !migration.on_the_old_side().is_empty()
        })
    }
}

impl Decisions {
    pub fn of_checkout(root: &Path) -> Decisions {
        Decisions {
            root: root.to_path_buf(),
            experiments: Records::of_checkout(root),
            adoptions: Files::in_directory(root.join(ADOPTIONS_DIRECTORY)),
            retirements: Files::in_directory(root.join(RETIREMENTS_DIRECTORY)),
            migrations: MigrationFiles::of_checkout(root),
        }
    }

    pub fn read(&self) -> Decided {
        Decided {
            experiments: self.experiments.loaded(),
            adoptions: self.adoptions.load(),
            retirements: self.retirements.load(),
            migrations: self.migrations.load(),
        }
    }

    pub fn load(&self) -> Result<Decided, Problems> {
        self.sound(self.read())
    }

    pub fn sound(&self, mut decided: Decided) -> Result<Decided, Problems> {
        let mut problems = decided.take_problems_of_files();
        problems.append(&mut decided.migrations.problems);
        problems.extend(self.disagreements(&decided));
        Problems::none_in(problems)?;
        Ok(decided)
    }

    pub fn disagreements(&self, decided: &Decided) -> Vec<Problem> {
        let mut problems = Vec::new();
        for (&id, adoption) in &decided.adoptions.records {
            problems.extend(self.problems_of_adoption(id, adoption, decided, was_ever_settled));
        }
        for (&id, retirement) in &decided.retirements.records {
            problems.extend(self.problems_of_retirement(id, retirement, decided, was_ever_settled));
        }
        for (slug, migration) in &decided.migrations.migrations {
            problems.extend(migration.problems(&self.migrations.path(slug), &decided.experiments));
        }
        problems
    }

    pub fn problems_of_new_adoption(&self, adoption: &Adoption, decided: &Decided) -> Vec<Problem> {
        self.problems_of_adoption(adoption.id, adoption, decided, is_settled)
    }

    pub fn problems_of_new_retirement(
        &self,
        retirement: &Retirement,
        decided: &Decided,
    ) -> Vec<Problem> {
        self.problems_of_retirement(retirement.id, retirement, decided, is_settled)
    }

    fn problems_of_adoption(
        &self,
        id: AdoptionId,
        adoption: &Adoption,
        decided: &Decided,
        fits: fn(&Record) -> bool,
    ) -> Vec<Problem> {
        let path = self.adoptions.path(id);
        let missing = adoption.unstated();
        let mut problems = Vec::new();
        if !missing.is_empty() {
            problems.push(Problem::Unstated {
                path: path.clone(),
                missing,
            });
        }
        problems.extend(misworded(&path, &adoption.title, || {
            texts_of_adoption(adoption)
        }));
        let fitness = Fitness {
            fits,
            otherwise: ADOPT_LATER,
        };
        problems.extend(unfit_evidence(&path, &adoption.evidence, decided, fitness));
        let is_retired = decided.retirement_of(id).is_some();
        if !is_retired {
            problems.extend(
                adoption
                    .beyond_its_issue()
                    .map(|scope| Problem::OnlyAnIssue {
                        path: path.clone(),
                        scope: scope.path.clone(),
                    }),
            );
        }
        problems.extend(adoption.scope.iter().filter_map(|scope| {
            malformed(&path, scope).or_else(|| {
                (!is_retired)
                    .then(|| self.not_in_force(&path, scope))
                    .flatten()
            })
        }));
        if let Some(arm) = &adoption.default_arm
            && arm.fingerprint_before == arm.fingerprint_after
        {
            problems.push(Problem::SameArm { path });
        }
        problems
    }

    fn problems_of_retirement(
        &self,
        id: RetirementId,
        retirement: &Retirement,
        decided: &Decided,
        fits: fn(&Record) -> bool,
    ) -> Vec<Problem> {
        let path = self.retirements.path(id);
        let missing = retirement.unstated();
        let mut problems = Vec::new();
        if !missing.is_empty() {
            problems.push(Problem::UnstatedRetirement {
                path: path.clone(),
                missing,
            });
        }
        problems.extend(misworded(&path, &retirement.title, || {
            texts_of_retirement(retirement)
        }));
        let fitness = Fitness {
            fits,
            otherwise: SAY_WHAT_WAS_OBSERVED,
        };
        problems.extend(unfit_evidence(
            &path,
            &retirement.evidence,
            decided,
            fitness,
        ));
        match &retirement.retires {
            Retires::Scope(scope) => {
                let mut kept: Vec<Problem> = malformed(&path, scope).into_iter().collect();
                if kept.is_empty() {
                    kept = still_trusted(&path, retirement, scope, decided);
                }
                if kept.is_empty() {
                    kept.extend(self.still_there(&path, retirement, scope, None));
                }
                problems.append(&mut kept);
            }
            Retires::Adoption(adoption) => {
                problems.extend(self.unretired_adoption(&path, retirement, *adoption, decided));
                problems.extend(retired_twice(path, id, *adoption, decided));
            }
        }
        problems
    }

    fn unretired_adoption(
        &self,
        path: &Path,
        retirement: &Retirement,
        id: AdoptionId,
        decided: &Decided,
    ) -> Vec<Problem> {
        if !decided.adoptions.ids.contains(&id) {
            return vec![Problem::NoAdoption {
                path: path.to_path_buf(),
                adoption: id,
                file: self.adoptions.path(id),
            }];
        }
        decided
            .adoptions
            .records
            .get(&id)
            .map_or_else(Vec::new, |adoption| {
                adoption
                    .scope
                    .iter()
                    .filter(|scope| scope.text.is_some() && scope.is_from_the_root())
                    .filter_map(|scope| self.still_there(path, retirement, scope, Some(adoption)))
                    .collect()
            })
    }

    fn not_in_force(&self, path: &Path, scope: &Scope) -> Option<Problem> {
        if scope.path.trim().is_empty() {
            return None;
        }
        let path = path.to_path_buf();
        let at = scope.path.clone();
        let scoped = self.root.join(&scope.path);
        let unreadable = |path, scope, why| Problem::UnreadableScope { path, scope, why };
        match scoped.try_exists() {
            Ok(true) => {}
            Ok(false) => return Some(Problem::NoScope { path, scope: at }),
            Err(why) => return Some(unreadable(path, at, why)),
        }
        let text = scope.text.as_ref()?;
        match std::fs::read_to_string(&scoped) {
            Ok(held) if held.contains(text) => None,
            Ok(_) => Some(Problem::NoScopeText {
                path,
                scope: at,
                text: text.clone(),
            }),
            Err(why) => Some(unreadable(path, at, why)),
        }
    }

    fn still_there(
        &self,
        path: &Path,
        retirement: &Retirement,
        scope: &Scope,
        adoption: Option<&Adoption>,
    ) -> Option<Problem> {
        let blank = |text: &str| text.trim().is_empty();
        if blank(&scope.path) || scope.text.as_deref().is_some_and(blank) {
            return None;
        }
        let path = path.to_path_buf();
        let scoped = self.root.join(&scope.path);
        let is_there = match &scope.text {
            None => std::fs::symlink_metadata(&scoped).map(|_| true),
            Some(text) => std::fs::read(&scoped)
                .map(|held| String::from_utf8_lossy(&held).contains(text.as_str())),
        };
        match is_there {
            Ok(false) => None,
            Ok(true) => {
                let title = retirement.titled();
                let return_when = retirement.return_when.clone();
                let at = scope.path.clone();
                Some(match &scope.text {
                    None => Problem::StillExists {
                        path,
                        title,
                        scope: at,
                        return_when,
                    },
                    Some(text) => Problem::StillInFile {
                        path,
                        claim: format!(
                            "{title} retires {}",
                            adoption.map_or_else(|| String::from("a text"), Adoption::titled)
                        ),
                        scope: at,
                        text: text.clone(),
                        return_when,
                    },
                })
            }
            Err(why) if matches!(why.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                None
            }
            Err(why) => Some(Problem::UnreadableScope {
                path,
                scope: scope.path.clone(),
                why,
            }),
        }
    }
}

fn still_trusted(
    path: &Path,
    retirement: &Retirement,
    scope: &Scope,
    decided: &Decided,
) -> Vec<Problem> {
    decided
        .migrations_that_need(scope)
        .map(|migration| Problem::StillTrusted {
            path: path.to_path_buf(),
            title: retirement.titled(),
            scope: scope.path.clone(),
            migration: Box::new(migration.clone()),
        })
        .collect()
}

fn retired_twice(
    path: PathBuf,
    id: RetirementId,
    adoption: AdoptionId,
    decided: &Decided,
) -> Option<Problem> {
    let retired = decided.adoptions.records.get(&adoption)?;
    let (_, first) = decided
        .retirements
        .records
        .range(..id)
        .find(|(_, earlier)| earlier.adoption() == Some(adoption))?;
    Some(Problem::RetiredTwice {
        path,
        adoption: retired.titled(),
        first: first.titled(),
    })
}

pub fn misworded<'a>(path: &Path, title: &str, texts: impl Fn() -> Vec<Text<'a>>) -> Vec<Problem> {
    let spans_lines = title
        .contains(['\n', '\r'])
        .then(|| Problem::TitleSpansLines {
            path: path.to_path_buf(),
        });
    spans_lines
        .into_iter()
        .chain(too_long(path, texts()))
        .chain(outside_the_repo(path, texts()))
        .collect()
}

pub fn malformed(path: &Path, scope: &Scope) -> Option<Problem> {
    if scope.path.trim().is_empty() {
        return None;
    }
    let path = path.to_path_buf();
    let at = scope.path.clone();
    if !scope.is_from_the_root() {
        return Some(Problem::ScopeNotFromRoot { path, scope: at });
    }
    let count = scope.text.as_ref()?.split_whitespace().count();
    (count > SCOPE_TEXT_MAX_WORDS).then_some(Problem::LongScopeText {
        path,
        scope: at,
        count,
    })
}

fn unfit_evidence(
    path: &Path,
    evidence: &[Id],
    decided: &Decided,
    fitness: Fitness,
) -> Vec<Problem> {
    let Loaded { ids, records, .. } = &decided.experiments;
    evidence
        .iter()
        .filter_map(|id| {
            let path = path.to_path_buf();
            if !ids.contains(id) {
                return Some(Problem::NoEvidence {
                    path,
                    evidence: *id,
                });
            }
            let record = records.get(id)?;
            (!(fitness.fits)(record)).then(|| Problem::UnsettledEvidence {
                path,
                title: record.title(),
                standing: record.standing_and_why(),
                otherwise: fitness.otherwise,
            })
        })
        .collect()
}

pub fn is_supported(record: &Record) -> bool {
    record.status() == State::Closed
        && record.outcome == Some(Outcome::Supported)
        && record.too_easy.is_none()
}

fn is_settled(record: &Record) -> bool {
    record.status() == State::Closed
        && record.outcome.is_some_and(settles)
        && record.too_easy.is_none()
}

fn was_ever_settled(record: &Record) -> bool {
    is_settled(record)
        || record
            .earlier_closings
            .iter()
            .any(|earlier| settles(earlier.outcome) && earlier.too_easy.is_none())
}

pub(crate) fn settles(outcome: Outcome) -> bool {
    matches!(outcome, Outcome::Supported | Outcome::Refuted)
}
