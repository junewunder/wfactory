use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use strum::Display;

use crate::decisions::{is_supported, malformed, misworded};
use crate::files::Loaded;
use crate::text::texts_of_migration;
use crate::{Error, Id, Problem, Record, Scope, Slug};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    pub(crate) slug: Slug,
    pub title: String,
    pub old: Implementation,
    pub new: Implementation,
    pub routes: Vec<Route>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Implementation {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "authoritative", rename_all = "snake_case", deny_unknown_fields)]
pub enum Route {
    Old {
        name: Slug,
        #[serde(default)]
        advance_when: String,
    },
    New {
        name: Slug,
        #[serde(default)]
        evidence: Vec<Id>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display)]
#[strum(serialize_all = "snake_case")]
pub enum RouteSide {
    Old,
    New,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Written {
    title: String,
    old: Implementation,
    new: Implementation,
    #[serde(default, rename = "route")]
    routes: Vec<Route>,
}

impl Written {
    pub fn named(self, slug: Slug) -> Migration {
        let Written {
            title,
            old,
            new,
            routes,
        } = self;
        Migration {
            slug,
            title,
            old,
            new,
            routes,
        }
    }
}

impl Route {
    pub fn name(&self) -> &Slug {
        match self {
            Route::Old { name, .. } | Route::New { name, .. } => name,
        }
    }

    pub fn side(&self) -> RouteSide {
        match self {
            Route::Old { .. } => RouteSide::Old,
            Route::New { .. } => RouteSide::New,
        }
    }

    pub fn evidence(&self) -> &[Id] {
        match self {
            Route::Old { .. } => &[],
            Route::New { evidence, .. } => evidence,
        }
    }

    fn unjustified(&self, path: &Path) -> Option<Problem> {
        let path = path.to_path_buf();
        match self {
            Route::Old { name, advance_when } if advance_when.trim().is_empty() => {
                Some(Problem::OldWithoutAdvance {
                    path,
                    route: name.clone(),
                })
            }
            Route::New { name, evidence } if evidence.is_empty() => {
                Some(Problem::NewWithoutEvidence {
                    path,
                    route: name.clone(),
                })
            }
            Route::Old { .. } | Route::New { .. } => None,
        }
    }

    fn unsupported(&self, path: &Path, experiments: &Loaded<Record>) -> Vec<Problem> {
        self.evidence()
            .iter()
            .filter_map(|id| {
                let path = path.to_path_buf();
                if !experiments.ids.contains(id) {
                    return Some(Problem::NoEvidence {
                        path,
                        evidence: *id,
                    });
                }
                let record = experiments.records.get(id)?;
                (!is_supported(record)).then(|| Problem::UnsupportedRoute {
                    path,
                    route: self.name().clone(),
                    title: record.title(),
                    standing: record.standing(),
                })
            })
            .collect()
    }
}

impl Migration {
    pub fn slug(&self) -> &Slug {
        &self.slug
    }

    pub fn titled(&self) -> String {
        format!("{} ({})", self.title, self.slug)
    }

    pub fn authoritative(&self, route: &Slug) -> Result<RouteSide, Error> {
        self.routes
            .iter()
            .find(|listed| listed.name() == route)
            .map(Route::side)
            .ok_or_else(|| Error::UnlistedRoute {
                title: self.titled(),
                slug: self.slug.clone(),
                route: route.clone(),
            })
    }

    pub fn implementation(&self, side: RouteSide) -> &Implementation {
        match side {
            RouteSide::Old => &self.old,
            RouteSide::New => &self.new,
        }
    }

    pub(crate) fn problems(&self, path: &Path, experiments: &Loaded<Record>) -> Vec<Problem> {
        let missing = self.unstated();
        let mut problems = Vec::new();
        if !missing.is_empty() {
            problems.push(Problem::UnstatedMigration {
                path: path.to_path_buf(),
                missing,
            });
        }
        problems.extend(misworded(path, &self.title, || texts_of_migration(self)));
        problems.extend([&self.old, &self.new].into_iter().filter_map(|side| {
            let scope = Scope {
                path: side.path.clone(),
                text: None,
            };
            malformed(path, &scope)
        }));
        let mut listed = BTreeSet::new();
        for route in &self.routes {
            if !listed.insert(route.name()) {
                problems.push(Problem::RouteListedTwice {
                    path: path.to_path_buf(),
                    route: route.name().clone(),
                });
            }
            problems.extend(route.unjustified(path));
            problems.extend(route.unsupported(path, experiments));
        }
        problems
    }

    fn unstated(&self) -> Vec<&'static str> {
        let blank = |text: &str| text.trim().is_empty();
        [
            ("title", blank(&self.title)),
            ("old.name", blank(&self.old.name)),
            ("old.path", blank(&self.old.path)),
            ("new.name", blank(&self.new.name)),
            ("new.path", blank(&self.new.path)),
            ("route", self.routes.is_empty()),
        ]
        .into_iter()
        .filter_map(|(field, unstated)| unstated.then_some(field))
        .collect()
    }
}
