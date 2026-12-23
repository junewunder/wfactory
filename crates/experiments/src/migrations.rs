use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use machines::Machine;

use crate::decisions::{Decided, Decisions, is_supported};
use crate::files::{parse_toml, path_in, read_toml, replace_text, stems};
use crate::migration::{Moved, Written};
use crate::route_edit::with_route_moved;
use crate::{
    Error, Id, Migration, Problem, Problems, Record, Retirement, Route, RouteMove, RouteSide,
    Scope, Slug,
};

pub const MIGRATIONS_DIRECTORY: &str = "experiments/migrations";

const NOUN: &str = "migration";

#[derive(Debug, Clone)]
pub struct MigrationFiles {
    directory: PathBuf,
}

pub struct LoadedMigrations {
    pub migrations: BTreeMap<Slug, Migration>,
    pub problems: Vec<Problem>,
}

#[derive(Debug, Clone)]
pub struct Migrations {
    decisions: Decisions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migrated {
    pub migration: Migration,
    pub old: OldImplementation,
    experiments: BTreeMap<Id, Record>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OldImplementation {
    Needed,
    NoLongerNeeded,
    Retired(Retirement),
}

impl MigrationFiles {
    pub fn of_checkout(root: &Path) -> MigrationFiles {
        MigrationFiles {
            directory: root.join(MIGRATIONS_DIRECTORY),
        }
    }

    pub fn path(&self, slug: &Slug) -> PathBuf {
        path_in(&self.directory, slug)
    }

    fn text(&self, slug: &Slug) -> Result<String, Error> {
        let path = self.path(slug);
        std::fs::read_to_string(&path).map_err(|why| Error::io("read", &path, why))
    }

    fn parse(&self, slug: &Slug, text: &str) -> Result<Migration, Problem> {
        parse_toml::<Written>(self.path(slug), NOUN, text).map(|it| it.named(slug.clone()))
    }

    fn replace(&self, slug: &Slug, text: &str) -> Result<(), Error> {
        replace_text(&self.directory, &self.path(slug), text)
    }

    pub fn load(&self) -> LoadedMigrations {
        let mut problems = Vec::new();
        let mut migrations = BTreeMap::new();
        for (path, stem) in stems(&self.directory, &mut problems) {
            let slug: Slug = match stem.parse() {
                Ok(slug) => slug,
                Err(why) => {
                    problems.push(Problem::BadMigrationName { path, why });
                    continue;
                }
            };
            match read_toml::<Written>(path, NOUN) {
                Ok(written) => {
                    migrations.insert(slug.clone(), written.named(slug));
                }
                Err(problem) => problems.push(problem),
            }
        }
        LoadedMigrations {
            migrations,
            problems,
        }
    }
}

impl OldImplementation {
    fn of(migration: &Migration, decided: &Decided) -> OldImplementation {
        let path = &migration.old.path;
        let whole = Scope {
            path: path.clone(),
            text: None,
        };
        if let Some(retirement) = decided.retirement_that_removes(path) {
            OldImplementation::Retired(retirement.clone())
        } else if decided.migrations_that_need(&whole).next().is_some() {
            OldImplementation::Needed
        } else {
            OldImplementation::NoLongerNeeded
        }
    }
}

impl Migrated {
    fn of(migration: Migration, decided: Decided) -> Migrated {
        Migrated {
            old: OldImplementation::of(&migration, &decided),
            migration,
            experiments: decided.experiments.records,
        }
    }

    pub fn evidence<'a>(&'a self, route: &'a Route) -> impl Iterator<Item = &'a Record> {
        self.cited(route.evidence())
    }

    pub fn cited<'a>(&'a self, evidence: &'a [Id]) -> impl Iterator<Item = &'a Record> {
        evidence.iter().filter_map(|id| self.experiments.get(id))
    }
}

impl Moved<'_> {
    fn event(self) -> RouteMove {
        match self {
            Moved::Advanced { .. } => RouteMove::Advance,
            Moved::Returned { .. } => RouteMove::Return,
        }
    }
}

impl Migrations {
    pub fn of_checkout(root: &Path) -> Migrations {
        Migrations {
            decisions: Decisions::of_checkout(root),
        }
    }

    pub fn path(&self, slug: &Slug) -> PathBuf {
        self.decisions.migrations.path(slug)
    }

    pub fn read(&self, slug: &Slug) -> Result<Migrated, Error> {
        let decided = self.decisions.load()?;
        let migration = self.listed(slug, &decided)?;
        Ok(Migrated::of(migration, decided))
    }

    pub fn advance(&self, slug: &Slug, route: &Slug, evidence: Id) -> Result<Migrated, Error> {
        self.transition(slug, route, Moved::Advanced { evidence })
    }

    pub fn return_to_old(
        &self,
        slug: &Slug,
        route: &Slug,
        reason: &str,
    ) -> Result<Migrated, Error> {
        if reason.trim().is_empty() {
            return Err(Error::Blank("reason"));
        }
        self.transition(slug, route, Moved::Returned { reason })
    }

    fn transition(&self, slug: &Slug, route: &Slug, moved: Moved<'_>) -> Result<Migrated, Error> {
        let mut decided = self.decisions.read();
        if !decided.migrations.migrations.contains_key(slug) {
            self.decisions.load()?;
        }
        let kept = self.listed(slug, &decided)?;
        let listed = kept.route(route)?;
        let from = listed.side();
        let event = moved.event();
        let to = machines::step(from, event).map_err(|why| Error::RouteStays {
            title: kept.titled(),
            route: route.clone(),
            side: from,
            why,
        })?;
        if let Moved::Advanced { evidence } = moved {
            self.refuse_unproved(&kept, route, evidence, &decided)?;
        }
        let files = &self.decisions.migrations;
        let text = with_route_moved(&files.text(slug)?, listed, &listed.moved_to(to, moved))
            .map_err(|why| Error::Unedited {
                path: files.path(slug),
                why,
            })?
            .ok_or_else(|| kept.unlisted(route))?;
        let migration = files
            .parse(slug, &text)
            .map_err(|problem| Error::Unmoved(Problems(vec![problem])))?;
        let before = self.decisions.disagreements(&decided);
        decided
            .migrations
            .migrations
            .insert(slug.clone(), migration.clone());
        let decided = match event {
            RouteMove::Advance => self.decisions.sound(decided),
            RouteMove::Return => {
                Problems::none_in(added(&before, self.decisions.disagreements(&decided)))
                    .map(|()| decided)
            }
        }
        .map_err(Error::Unmoved)?;
        files.replace(slug, &text)?;
        let (evidence, note) = match moved {
            Moved::Advanced { evidence } => (Some(evidence.to_string()), None),
            Moved::Returned { reason } => (None, Some(reason.trim())),
        };
        tracing::info!(
            name: "transition",
            machine = RouteSide::NAME,
            id = %format_args!("{slug}/{route}"),
            migration = %slug,
            route = %route,
            from = %from,
            event = %event,
            to = %to,
            evidence,
            note,
            "transition"
        );
        Ok(Migrated::of(migration, decided))
    }

    fn refuse_unproved(
        &self,
        migration: &Migration,
        route: &Slug,
        evidence: Id,
        decided: &Decided,
    ) -> Result<(), Error> {
        if !decided.experiments.ids.contains(&evidence) {
            return Err(Error::Missing {
                id: evidence,
                path: self.decisions.experiments.path(evidence),
            });
        }
        match decided.experiments.records.get(&evidence) {
            Some(record) if !is_supported(record) => Err(Error::Unproved {
                migration: migration.titled(),
                route: route.clone(),
                evidence: record.title(),
                standing: record.standing(),
            }),
            Some(_) | None => Ok(()),
        }
    }

    fn listed(&self, slug: &Slug, decided: &Decided) -> Result<Migration, Error> {
        let migrations = &decided.migrations.migrations;
        migrations
            .get(slug)
            .cloned()
            .ok_or_else(|| Error::NoMigration {
                slug: slug.clone(),
                path: self.path(slug),
                titles: migrations.values().map(Migration::titled).collect(),
            })
    }
}

fn added(before: &[Problem], after: Vec<Problem>) -> Vec<Problem> {
    let before: BTreeSet<String> = before.iter().map(Problem::to_string).collect();
    after
        .into_iter()
        .filter(|problem| !before.contains(&problem.to_string()))
        .collect()
}
