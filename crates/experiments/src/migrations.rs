use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::decisions::Decisions;
use crate::files::{path_in, read_toml, stems};
use crate::migration::Written;
use crate::{Error, Id, Migration, Problem, Record, Route, Slug};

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
    experiments: BTreeMap<Id, Record>,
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

impl Migrated {
    pub fn evidence<'a>(&'a self, route: &'a Route) -> impl Iterator<Item = &'a Record> {
        route
            .evidence()
            .iter()
            .filter_map(|id| self.experiments.get(id))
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
        let mut decided = self.decisions.load()?;
        match decided.migrations.migrations.remove(slug) {
            Some(migration) => Ok(Migrated {
                migration,
                experiments: decided.experiments.records,
            }),
            None => Err(Error::NoMigration {
                slug: slug.clone(),
                path: self.path(slug),
                titles: decided
                    .migrations
                    .migrations
                    .values()
                    .map(Migration::titled)
                    .collect(),
            }),
        }
    }
}
