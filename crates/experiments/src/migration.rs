use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::decisions::{is_supported, malformed, misworded};
use crate::files::Loaded;
use crate::text::texts_of_migration;
use crate::{Error, Id, Problem, Record, RouteSide, Scope, Slug};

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
        #[serde(default, skip_serializing_if = "String::is_empty")]
        advance_when: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        returned: Vec<Returned>,
    },
    New {
        name: Slug,
        #[serde(default)]
        evidence: Vec<Id>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        advance_when: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        returned: Vec<Returned>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Returned {
    pub evidence: Vec<Id>,
    pub reason: String,
}

#[derive(Debug, Clone, Copy)]
pub enum Moved<'a> {
    Advanced { evidence: Id },
    Returned { reason: &'a str },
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

    pub fn advance_when(&self) -> &str {
        match self {
            Route::Old { advance_when, .. } | Route::New { advance_when, .. } => advance_when,
        }
    }

    pub fn returned(&self) -> &[Returned] {
        match self {
            Route::Old { returned, .. } | Route::New { returned, .. } => returned,
        }
    }

    pub(crate) fn moved_to(&self, side: RouteSide, moved: Moved<'_>) -> Route {
        let name = self.name().clone();
        let advance_when = self.advance_when().to_owned();
        let mut returned = self.returned().to_vec();
        let evidence = match moved {
            Moved::Advanced { evidence } => vec![evidence],
            Moved::Returned { reason } => {
                returned.push(Returned {
                    evidence: self.evidence().to_vec(),
                    reason: reason.trim().to_owned(),
                });
                Vec::new()
            }
        };
        match side {
            RouteSide::Old => Route::Old {
                name,
                advance_when,
                returned,
            },
            RouteSide::New => Route::New {
                name,
                evidence,
                advance_when,
                returned,
            },
        }
    }

    fn unjustified(&self, path: &Path) -> Option<Problem> {
        let path = path.to_path_buf();
        match self {
            Route::Old {
                name,
                advance_when,
                returned,
            } if advance_when.trim().is_empty() && returned.is_empty() => {
                Some(Problem::OldWithoutAdvance {
                    path,
                    route: name.clone(),
                })
            }
            Route::New { name, evidence, .. } if evidence.is_empty() => {
                Some(Problem::NewWithoutEvidence {
                    path,
                    route: name.clone(),
                })
            }
            Route::Old { .. } | Route::New { .. } => None,
        }
    }

    fn unknown_evidence(&self, path: &Path, experiments: &Loaded<Record>) -> Vec<Problem> {
        let earlier = self.returned().iter().flat_map(|it| &it.evidence);
        let cited: BTreeSet<&Id> = self.evidence().iter().chain(earlier).collect();
        cited
            .into_iter()
            .filter(|id| !experiments.ids.contains(id))
            .map(|id| Problem::NoEvidence {
                path: path.to_path_buf(),
                evidence: *id,
            })
            .collect()
    }

    fn unexplained_returns(&self, path: &Path) -> Vec<Problem> {
        (1..)
            .zip(self.returned())
            .filter_map(|(nth, returned)| {
                let missing: Vec<&'static str> = [
                    ("evidence", returned.evidence.is_empty()),
                    ("reason", returned.reason.trim().is_empty()),
                ]
                .into_iter()
                .filter_map(|(field, unstated)| unstated.then_some(field))
                .collect();
                (!missing.is_empty()).then(|| Problem::ReturnedWithout {
                    path: path.to_path_buf(),
                    route: self.name().clone(),
                    nth,
                    missing,
                })
            })
            .collect()
    }

    fn unsupported(
        &self,
        path: &Path,
        migration: &Slug,
        experiments: &Loaded<Record>,
    ) -> Vec<Problem> {
        self.evidence()
            .iter()
            .filter_map(|id| {
                let path = path.to_path_buf();
                let record = experiments.records.get(id)?;
                (!is_supported(record)).then(|| Problem::UnsupportedRoute {
                    path,
                    migration: migration.clone(),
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
        self.route(route).map(Route::side)
    }

    pub(crate) fn route(&self, route: &Slug) -> Result<&Route, Error> {
        self.routes
            .iter()
            .find(|listed| listed.name() == route)
            .ok_or_else(|| self.unlisted(route))
    }

    pub(crate) fn unlisted(&self, route: &Slug) -> Error {
        Error::UnlistedRoute {
            title: self.titled(),
            slug: self.slug.clone(),
            route: route.clone(),
        }
    }

    pub(crate) fn on_the_old_side(&self) -> Vec<Slug> {
        self.routes
            .iter()
            .filter(|route| route.side() == RouteSide::Old)
            .map(|route| route.name().clone())
            .collect()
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
            problems.extend(route.unexplained_returns(path));
            problems.extend(route.unknown_evidence(path, experiments));
            problems.extend(route.unsupported(path, &self.slug, experiments));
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
