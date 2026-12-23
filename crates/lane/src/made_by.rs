use std::collections::{HashMap, HashSet};

use rusqlite::{OptionalExtension, params};
use tracker::{LandingStep, PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP, UnitId};

use crate::git::ToolError;
use crate::landed_change::{Change, Found, Landings};
use crate::pull_request::PULL_REQUEST_PUSH_STEP;
use crate::undo::NotUndone;

const ASKED_AT_ONCE: usize = 500;

#[derive(Debug)]
pub(crate) struct Brought {
    landed: Vec<(UnitId, String)>,
    made: Vec<Made>,
    known: HashMap<String, Known>,
    works: HashMap<String, Work>,
}

#[derive(Debug)]
struct Made {
    unit: UnitId,
    attempt: u32,
    commit: String,
    from: Option<String>,
    is_landing: bool,
}

#[derive(Debug)]
struct Known {
    authored: String,
    parents: Vec<String>,
}

#[derive(Debug, Default)]
struct Work {
    on_the_branch: Vec<String>,
    first_made_by: Option<Maker>,
}

#[derive(Debug, Clone, Copy)]
struct Maker {
    unit: UnitId,
    attempt: u32,
}

#[derive(Debug, Default)]
pub(crate) struct Others {
    pub(crate) newest_first: Vec<(UnitId, String)>,
    pub(crate) below: Below,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Below {
    #[default]
    OnlyOthers,
    WorkOfTheUnit,
    WorkOfNobodyKnown,
}

impl Brought {
    fn work(&self, commit: &str) -> Option<&Work> {
        self.works.get(&self.known.get(commit)?.authored)
    }

    fn maker(&self, commit: &str) -> Option<UnitId> {
        Some(self.work(commit)?.first_made_by?.unit)
    }

    fn same_work_on_the_branch(&self, commit: &str) -> &[String] {
        self.work(commit)
            .map_or(&[], |work| work.on_the_branch.as_slice())
    }

    fn is_merge(&self, commit: &str) -> bool {
        self.known
            .get(commit)
            .is_some_and(|known| known.parents.len() > 1)
    }

    fn landed_by_one_unit_alone(&self, commit: &str) -> bool {
        let by: HashSet<UnitId> = self
            .landed
            .iter()
            .filter(|(_, landed)| landed == commit)
            .map(|(unit, _)| *unit)
            .collect();
        by.len() == 1
    }
}

impl Landings<'_> {
    pub(crate) fn brought(&self, all: &[LandingStep], tip: &str) -> Result<Brought, NotUndone> {
        let mut brought = Brought {
            landed: self.commits_landed_by_each(all)?,
            made: self.made()?,
            known: HashMap::new(),
            works: HashMap::new(),
        };
        if brought.made.is_empty() {
            return Ok(brought);
        }
        brought.known = self.known(&[tip])?;
        for (commit, known) in &brought.known {
            let work = brought.works.entry(known.authored.clone()).or_default();
            work.on_the_branch.push(commit.clone());
        }
        let mut commits: Vec<&str> = brought
            .made
            .iter()
            .map(|made| made.commit.as_str())
            .filter(|commit| !brought.known.contains_key(*commit))
            .collect();
        commits.sort_unstable();
        commits.dedup();
        let not_on_the_branch = format!("^{tip}");
        let mut beside = HashMap::new();
        for some in commits.chunks(ASKED_AT_ONCE) {
            let asked = [&["--ignore-missing"], some, &[not_on_the_branch.as_str()]].concat();
            beside.extend(self.known(&asked)?);
        }
        brought.known.extend(beside);
        for made in &brought.made {
            if made.is_landing
                && (brought.is_merge(&made.commit)
                    || !brought.landed_by_one_unit_alone(&made.commit))
            {
                continue;
            }
            for commit in self.commits_of(made, &brought.known)? {
                if let Some(known) = brought.known.get(&commit)
                    && let Some(work) = brought.works.get_mut(&known.authored)
                {
                    work.first_made_by.get_or_insert(Maker {
                        unit: made.unit,
                        attempt: made.attempt,
                    });
                }
            }
        }
        Ok(brought)
    }

    pub(crate) fn of_others(
        &self,
        change: &Change,
        held: &HashSet<String>,
        unit: UnitId,
        brought: &Brought,
    ) -> Result<Others, NotUndone> {
        let mut landed_with: HashMap<String, UnitId> = HashMap::new();
        for (other, commit) in &brought.landed {
            if *other != unit && *commit != change.after && held.contains(commit) {
                for below in self.between(&change.before, commit)? {
                    landed_with.entry(below).or_insert(*other);
                }
            }
        }
        let mut newest_first = Vec::new();
        for commit in self.newest_first(&change.before, &change.after)? {
            let maker = brought.maker(&commit);
            let lander = landed_with.get(&commit).copied();
            let other = match maker {
                Some(maker) if maker == unit => None,
                Some(maker) => {
                    let again =
                        lander.is_none() && self.held_before(&commit, change, held, brought)?;
                    (!again).then_some(maker)
                }
                None => lander,
            };
            if let Some(other) = other {
                newest_first.push((other, commit));
            }
        }
        Ok(Others {
            below: self.below(change, &newest_first, brought)?,
            newest_first,
        })
    }

    fn below(
        &self,
        change: &Change,
        others: &[(UnitId, String)],
        brought: &Brought,
    ) -> Result<Below, ToolError> {
        if others.is_empty() {
            return Ok(Below::OnlyOthers);
        }
        let theirs: HashSet<&str> = others.iter().map(|(_, commit)| commit.as_str()).collect();
        let before = format!("^{}", change.before);
        let mut asked = vec!["rev-list", before.as_str()];
        asked.extend(&theirs);
        let listed = self.git.run(self.root, &asked)?;
        let mut below = Below::OnlyOthers;
        for commit in listed.lines().filter(|commit| !theirs.contains(commit)) {
            if brought.maker(commit).is_some() {
                below = Below::WorkOfTheUnit;
            } else if !brought.is_merge(commit) {
                return Ok(Below::WorkOfNobodyKnown);
            }
        }
        Ok(below)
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
            .filter(|made| !made.is_landing && made.unit < unit && made.commit == start);
        let mut lost = None;
        for made in makers {
            if brought
                .same_work_on_the_branch(&made.commit)
                .iter()
                .any(|commit| held.contains(commit))
                || self.held_before(&made.commit, change, held, brought)?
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
        let mut own: Vec<(&Work, Maker)> = brought
            .works
            .values()
            .filter_map(|work| Some((work, work.first_made_by?)))
            .filter(|(_, maker)| maker.unit == unit)
            .collect();
        if own.is_empty() {
            return Ok(Vec::new());
        }
        let mut landed_itself = HashSet::new();
        for step in all.iter().filter(|step| step.unit == unit) {
            landed_itself.extend(self.range_of(step)?.1);
        }
        own.retain(|(work, _)| {
            !work
                .on_the_branch
                .iter()
                .any(|commit| landed_itself.contains(commit))
        });
        let mut looked_for: HashMap<&str, u32> = own
            .iter()
            .flat_map(|(work, maker)| {
                let commits = work.on_the_branch.iter();
                commits.map(|commit| (commit.as_str(), maker.attempt))
            })
            .collect();
        let mut carried = Vec::new();
        for step in all {
            if looked_for.is_empty() {
                break;
            }
            if step.unit == unit
                || step.added_nothing()
                || !self.has(&step.commit)?
                || !self.holds_any(&step.commit, looked_for.keys().copied())?
            {
                continue;
            }
            let (change, range) = self.range_of(step)?;
            let mut here: Vec<&str> = looked_for
                .keys()
                .copied()
                .filter(|commit| range.contains(*commit))
                .collect();
            if here.is_empty() {
                continue;
            }
            here.sort_unstable();
            let asked = [&["merge-base", "--independent"], here.as_slice()].concat();
            for last in self.git.run(self.root, &asked)?.lines() {
                let args = ["merge-base", change.before.as_str(), last];
                carried.push(LandingStep {
                    effect: step.effect,
                    unit,
                    attempt: looked_for[last],
                    commit: last.to_owned(),
                    onto: Some(self.git.run(self.root, &args)?),
                    pull_request: None,
                });
            }
            for commit in here {
                looked_for.remove(commit);
            }
        }
        Ok(carried)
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

    fn holds_any<'c>(
        &self,
        commit: &str,
        looked_for: impl Iterator<Item = &'c str>,
    ) -> Result<bool, ToolError> {
        let looked_for: Vec<&str> = looked_for.collect();
        let not_held = format!("^{commit}");
        let asked = [&["rev-list", not_held.as_str()], looked_for.as_slice()].concat();
        let listed = self.git.run(self.root, &asked)?;
        let beyond: HashSet<&str> = listed.lines().collect();
        Ok(looked_for.iter().any(|commit| !beyond.contains(commit)))
    }

    fn held_before(
        &self,
        commit: &str,
        change: &Change,
        held: &HashSet<String>,
        brought: &Brought,
    ) -> Result<bool, ToolError> {
        for same in brought.same_work_on_the_branch(commit) {
            if !held.contains(same) && self.holds(&change.before, same)? {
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

    fn commits_of(
        &self,
        made: &Made,
        known: &HashMap<String, Known>,
    ) -> Result<Vec<String>, ToolError> {
        if !known.contains_key(&made.commit) {
            return Ok(Vec::new());
        }
        let Some(from) = &made.from else {
            return Ok(vec![made.commit.clone()]);
        };
        let mut line = Vec::new();
        let mut at = &made.commit;
        while let Some(Known { parents, .. }) = known.get(at)
            && let [parent] = parents.as_slice()
        {
            line.push(at.clone());
            if parent == from {
                return Ok(line);
            }
            at = parent;
        }
        if !known.contains_key(from) && !self.has(from)? {
            return Ok(vec![made.commit.clone()]);
        }
        Ok(self.between(from, &made.commit)?.into_iter().collect())
    }

    fn made(&self) -> Result<Vec<Made>, NotUndone> {
        let mut made: Vec<Made> = self
            .conn
            .prepare(
                "SELECT handed_at AS at, unit, attempt, commit_sha AS made, base AS began,
                        0 AS is_landing FROM candidate
                 UNION SELECT started_at, unit, attempt, json_extract(input, '$.commit') AS made,
                              json_extract(input, '$.onto'), 0
                       FROM effect WHERE kind = 'push' AND made IS NOT NULL
                 UNION SELECT started_at, unit, attempt, json_extract(result, '$.head') AS made,
                              NULL, 0
                       FROM effect WHERE kind IN (?1, ?2) AND made IS NOT NULL
                 UNION SELECT started_at, unit, attempt, json_extract(input, '$.commit') AS made,
                              NULL, 1
                       FROM effect WHERE kind = ?3 AND made IS NOT NULL
                 ORDER BY at, unit, attempt",
            )?
            .query_map(
                params![
                    PULL_REQUEST_STEP,
                    PULL_REQUEST_PUSH_STEP,
                    PULL_REQUEST_LANDED_STEP
                ],
                |row| {
                    Ok(Made {
                        unit: UnitId(row.get(1)?),
                        attempt: row.get(2)?,
                        commit: row.get(3)?,
                        from: row.get(4)?,
                        is_landing: row.get(5)?,
                    })
                },
            )?
            .collect::<Result<_, _>>()?;
        made.retain(|made| made.from.as_ref() != Some(&made.commit));
        Ok(made)
    }

    fn known(&self, commits: &[&str]) -> Result<HashMap<String, Known>, ToolError> {
        let asked = [
            &[
                "log",
                "-z",
                "--no-show-signature",
                "--format=%H %P%n%ae %at%n%B",
            ],
            commits,
        ]
        .concat();
        let listed = self.git.run(self.root, &asked)?;
        Ok(listed
            .split('\0')
            .filter_map(|told| told.split_once('\n'))
            .filter_map(|(ids, authored)| {
                let mut ids = ids.split_whitespace().map(str::to_owned);
                let commit = ids.next()?;
                let known = Known {
                    authored: authored.trim_end().to_owned(),
                    parents: ids.collect(),
                };
                Some((commit, known))
            })
            .collect())
    }
}
