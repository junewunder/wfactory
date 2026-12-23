use std::collections::{HashMap, HashSet};

use rusqlite::{OptionalExtension, params};
use tracker::{LandingStep, PULL_REQUEST_STEP, UnitId};

use crate::git::ToolError;
use crate::landed_change::{Change, Found, Landings};
use crate::pull_request::PULL_REQUEST_PUSH_STEP;
use crate::undo::NotUndone;

const ASKED_AT_ONCE: usize = 500;

#[derive(Debug)]
pub(crate) struct Brought {
    landed: Vec<(UnitId, String)>,
    made: Vec<Made>,
}

#[derive(Debug)]
struct Made {
    unit: UnitId,
    attempt: u32,
    commit: String,
    from: Option<String>,
    on_the_branch: Vec<String>,
}

impl Brought {
    fn made_by(&self, unit: UnitId) -> impl Iterator<Item = &Made> {
        self.made.iter().filter(move |made| made.unit == unit)
    }

    fn made_earlier_than(&self, made: &Made, commit: &String) -> impl Iterator<Item = UnitId> {
        self.made
            .iter()
            .filter(move |other| other.unit < made.unit && other.on_the_branch.contains(commit))
            .map(|other| other.unit)
    }
}

impl Landings<'_> {
    pub(crate) fn brought(&self, all: &[LandingStep], tip: &str) -> Result<Brought, NotUndone> {
        Ok(Brought {
            landed: self.commits_landed_by_each(all)?,
            made: self.made(tip)?,
        })
    }

    pub(crate) fn of_others(
        &self,
        change: &Change,
        held: &HashSet<String>,
        unit: UnitId,
        brought: &Brought,
    ) -> Result<Vec<(UnitId, String)>, NotUndone> {
        let beside = |commit: &String| *commit != change.after && held.contains(commit);
        let mut found: Vec<(UnitId, String)> = brought
            .landed
            .iter()
            .filter(|(other, commit)| *other != unit && beside(commit))
            .cloned()
            .collect();
        for made in brought.made.iter().filter(|made| made.unit != unit) {
            let here: Vec<&String> = made
                .on_the_branch
                .iter()
                .filter(|commit| beside(commit))
                .filter(|commit| !brought.made_earlier_than(made, commit).any(|by| by == unit))
                .collect();
            if here.is_empty()
                || self.held_before(made, change, held)?
                || self.was_there_already(made)?
            {
                continue;
            }
            for commit in here {
                let one = (made.unit, commit.clone());
                if !found.contains(&one) {
                    found.push(one);
                }
            }
        }
        Ok(found)
    }

    pub(crate) fn lost_in(
        &self,
        change: &Change,
        held: &HashSet<String>,
        unit: UnitId,
        brought: &Brought,
    ) -> Result<Option<UnitId>, NotUndone> {
        let start: Option<String> = self
            .conn
            .query_row(
                "SELECT starts_from FROM unit WHERE id = ?1",
                params![unit.0],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let Some(start) = start else {
            return Ok(None);
        };
        let makers = brought
            .made
            .iter()
            .filter(|made| made.unit < unit && made.commit == start);
        let mut lost = None;
        for made in makers {
            if made
                .on_the_branch
                .iter()
                .any(|commit| held.contains(commit))
                || self.held_before(made, change, held)?
                || self.landed_before(made.unit, change, brought)?
            {
                return Ok(None);
            }
            lost = lost.or(Some(made.unit));
        }
        Ok(lost)
    }

    pub(crate) fn carried_in_by_others(
        &self,
        unit: UnitId,
        all: &[LandingStep],
        brought: &Brought,
    ) -> Result<Vec<LandingStep>, NotUndone> {
        let mut own: Vec<(&Made, &String)> = brought
            .made_by(unit)
            .flat_map(|made| made.on_the_branch.iter().map(move |commit| (made, commit)))
            .filter(|(made, commit)| brought.made_earlier_than(made, commit).next().is_none())
            .collect();
        if own.is_empty() {
            return Ok(Vec::new());
        }
        let mut landed_itself = HashSet::new();
        for step in all.iter().filter(|step| step.unit == unit) {
            landed_itself.extend(self.range_of(step)?.1);
        }
        let mut seen = HashSet::new();
        own.retain(|(made, commit)| {
            seen.insert(*commit)
                && !made
                    .on_the_branch
                    .iter()
                    .any(|commit| landed_itself.contains(commit))
        });
        let mut carried: Vec<LandingStep> = Vec::new();
        for (made, commit) in own {
            if self.was_there_already(made)? {
                continue;
            }
            for step in all {
                if step.unit == unit
                    || step.added_nothing()
                    || !self.has(&step.commit)?
                    || !self.holds(&step.commit, commit)?
                {
                    continue;
                }
                let (change, range) = self.range_of(step)?;
                if !range.contains(commit) {
                    continue;
                }
                let args = ["merge-base", change.before.as_str(), commit];
                carried.push(LandingStep {
                    effect: step.effect,
                    unit,
                    attempt: made.attempt,
                    commit: commit.clone(),
                    onto: Some(self.git.run(self.root, &args)?),
                    pull_request: None,
                });
                break;
            }
        }
        let mut last_of_each = Vec::new();
        for step in &carried {
            let mut below = false;
            for other in carried.iter().filter(|other| other.commit != step.commit) {
                below = below || self.holds(&other.commit, &step.commit)?;
            }
            if !below {
                last_of_each.push(step.clone());
            }
        }
        last_of_each.sort_by_key(|step| step.effect);
        Ok(last_of_each)
    }

    fn range_of(&self, step: &LandingStep) -> Result<(Change, HashSet<String>), NotUndone> {
        let offline = Landings {
            remote: None,
            ..*self
        };
        let change = match offline.with_what_came_along(step) {
            Ok(Found::Change(change)) => change,
            Ok(Found::CannotBeToldApart(mixed)) => mixed.change,
            Err(NotUndone::HeadMissing { .. }) => self.whole(&step.commit)?,
            Err(error) => return Err(error),
        };
        let range = self.between(&change.before, &change.after)?;
        Ok((change, range))
    }

    fn held_before(
        &self,
        made: &Made,
        change: &Change,
        held: &HashSet<String>,
    ) -> Result<bool, ToolError> {
        for commit in made
            .on_the_branch
            .iter()
            .filter(|commit| !held.contains(*commit))
        {
            if self.holds(&change.before, commit)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn landed_before(
        &self,
        unit: UnitId,
        change: &Change,
        brought: &Brought,
    ) -> Result<bool, ToolError> {
        for (_, commit) in brought.landed.iter().filter(|(by, _)| *by == unit) {
            if self.has(commit)? && self.holds(&change.before, commit)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn was_there_already(&self, made: &Made) -> Result<bool, ToolError> {
        match &made.from {
            Some(from) if self.has(from)? && self.has(&made.commit)? => {
                self.holds(from, &made.commit)
            }
            _ => Ok(false),
        }
    }

    fn made(&self, tip: &str) -> Result<Vec<Made>, NotUndone> {
        let mut made: Vec<Made> = self
            .conn
            .prepare(
                "SELECT unit, attempt, commit_sha AS made, base AS began FROM candidate
                 UNION SELECT unit, attempt, json_extract(input, '$.commit') AS made,
                              json_extract(input, '$.onto')
                       FROM effect WHERE kind = 'push' AND made IS NOT NULL
                 UNION SELECT unit, attempt, json_extract(result, '$.head') AS made, NULL
                       FROM effect WHERE kind IN (?1, ?2) AND made IS NOT NULL
                 ORDER BY 1, 2",
            )?
            .query_map(params![PULL_REQUEST_STEP, PULL_REQUEST_PUSH_STEP], |row| {
                Ok(Made {
                    unit: UnitId(row.get(0)?),
                    attempt: row.get(1)?,
                    commit: row.get(2)?,
                    from: row.get(3)?,
                    on_the_branch: Vec::new(),
                })
            })?
            .collect::<Result<_, _>>()?;
        made.retain(|made| made.from.as_ref() != Some(&made.commit));
        if made.is_empty() {
            return Ok(made);
        }
        let on_the_branch = self.authored_as(&[tip])?;
        let mut by_author: HashMap<&str, Vec<&str>> = HashMap::new();
        for (commit, authored) in &on_the_branch {
            by_author.entry(authored).or_default().push(commit);
        }
        let mut commits: Vec<&str> = made.iter().map(|made| made.commit.as_str()).collect();
        commits.sort_unstable();
        commits.dedup();
        let mut authored_as = HashMap::new();
        for some in commits.chunks(ASKED_AT_ONCE) {
            authored_as
                .extend(self.authored_as(&[&["--no-walk", "--ignore-missing"], some].concat())?);
        }
        for made in &mut made {
            if let Some(commits) = authored_as
                .get(&made.commit)
                .and_then(|authored| by_author.get(authored.as_str()))
            {
                made.on_the_branch = commits.iter().map(ToString::to_string).collect();
            }
        }
        Ok(made)
    }

    fn authored_as(&self, commits: &[&str]) -> Result<HashMap<String, String>, ToolError> {
        let asked = [
            &[
                "log",
                "-z",
                "--no-show-signature",
                "--format=%H%n%ae %at%n%B",
            ],
            commits,
        ]
        .concat();
        let listed = self.git.run(self.root, &asked)?;
        Ok(listed
            .split('\0')
            .filter_map(|told| told.split_once('\n'))
            .map(|(commit, authored)| (commit.to_owned(), authored.trim_end().to_owned()))
            .collect())
    }
}
