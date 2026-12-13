use tracker::Unit;

use crate::check::{Check, MayChange, RunCheck};
use crate::{Cx, Error, Stop};

pub use tracker::SHARED_SCOPE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    name: String,
    may_change: MayChange,
    checks: Vec<RunCheck>,
}

impl Scope {
    pub fn new(
        name: &str,
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Scope, Error> {
        Ok(Scope {
            name: name.to_owned(),
            may_change: MayChange::new(patterns)?,
            checks: Vec::new(),
        })
    }

    pub fn shared(patterns: impl IntoIterator<Item = impl Into<String>>) -> Result<Scope, Error> {
        Scope::new(SHARED_SCOPE, patterns)
    }

    pub fn check(mut self, check: RunCheck) -> Scope {
        self.checks.push(check);
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn may_change(&self) -> &MayChange {
        &self.may_change
    }

    pub fn checks(&self) -> &[RunCheck] {
        &self.checks
    }

    pub fn is_shared(&self) -> bool {
        self.name == SHARED_SCOPE
    }

    fn run_checks(&self) -> impl Iterator<Item = Check> + '_ {
        self.checks.iter().cloned().map(Check::Run)
    }
}

pub type ScopeOf = fn(&Unit) -> String;

#[derive(Debug, Clone)]
pub struct Scopes {
    scopes: Vec<Scope>,
    scope_of: ScopeOf,
}

fn is_scope_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

impl Scopes {
    pub fn new(scopes: Vec<Scope>, scope_of: ScopeOf) -> Result<Scopes, Error> {
        let mut seen: Vec<&str> = Vec::new();
        for scope in &scopes {
            if !is_scope_name(scope.name()) {
                return Err(Error::BadScopeName {
                    name: scope.name.clone(),
                });
            }
            if seen.contains(&scope.name()) {
                return Err(if scope.is_shared() {
                    Error::SharedScopeTwice
                } else {
                    Error::ScopeNamedTwice {
                        name: scope.name.clone(),
                    }
                });
            }
            seen.push(scope.name());
        }
        if !seen.contains(&SHARED_SCOPE) {
            return Err(Error::NoSharedScope {
                names: seen.join(", "),
            });
        }
        Ok(Scopes { scopes, scope_of })
    }

    pub fn all(&self) -> &[Scope] {
        &self.scopes
    }

    pub fn named(&self, name: &str) -> Option<&Scope> {
        self.scopes.iter().find(|scope| scope.name() == name)
    }

    pub fn names(&self) -> Vec<&str> {
        self.scopes.iter().map(Scope::name).collect()
    }

    pub fn unit_scope_names(&self) -> Vec<String> {
        self.names()
            .into_iter()
            .filter(|name| *name != SHARED_SCOPE)
            .map(String::from)
            .collect()
    }

    pub fn of_unit(&self, unit: &Unit) -> Result<&Scope, Error> {
        let named = (self.scope_of)(unit);
        self.named(&named).ok_or_else(|| Error::UnknownScope {
            unit: unit.id,
            named,
            names: self.names().join(", "),
        })
    }

    pub fn landing_checks(&self, scope_name: &str) -> Result<Vec<Check>, Error> {
        let Some(scope) = self.named(scope_name) else {
            return Err(Error::NoScopeNamed {
                named: scope_name.to_owned(),
                names: self.names().join(", "),
            });
        };
        if !scope.is_shared() {
            return Ok(scope.run_checks().collect());
        }
        let mut checks: Vec<Check> = scope.run_checks().collect();
        for other in self.scopes.iter().filter(|other| !other.is_shared()) {
            checks.extend(other.run_checks());
        }
        Ok(checks)
    }

    pub fn checks_run_again(&self, landing: &str, came_in: &[String]) -> bool {
        let Some(landing) = self.named(landing) else {
            return !came_in.is_empty();
        };
        if landing.is_shared() {
            return !came_in.is_empty();
        }
        came_in
            .iter()
            .any(|path| !self.only_another_unit_scope_reads(landing, path))
    }

    fn only_another_unit_scope_reads(&self, landing: &Scope, path: &str) -> bool {
        let under = |scope: &Scope| scope.may_change.allows(path);
        !under(landing)
            && self
                .scopes
                .iter()
                .filter(|scope| scope.is_shared())
                .all(|shared| !under(shared))
            && self
                .scopes
                .iter()
                .filter(|scope| !scope.is_shared() && scope.name != landing.name)
                .any(under)
    }
}

impl<'a> Cx<'a> {
    pub fn scope_gate(&self) -> Result<Vec<Check>, Stop> {
        let Some(scopes) = self.scopes else {
            return Ok(Vec::new());
        };
        let scope = scopes.of_unit(&self.unit)?;
        let mut gate = vec![Check::MayChange(scope.may_change.clone())];
        gate.extend(scope.run_checks());
        Ok(gate)
    }

    pub(crate) fn scope(&self) -> Result<Option<&'a Scope>, Stop> {
        match self.scopes {
            None => Ok(None),
            Some(scopes) => Ok(Some(scopes.of_unit(&self.unit)?)),
        }
    }
}

pub fn outside_its_scope(scope: &Scope, outside: &[&str]) -> String {
    let patterns = scope.may_change.patterns().join(", ");
    let belongs = if scope.is_shared() {
        String::from(
            "A change outside them belongs to no scope of this factory: undo it, or if this unit really needs it, say so with `submit --outcome needs` so the owner can widen the shared scope",
        )
    } else {
        format!(
            "A change outside them belongs in a unit of the {SHARED_SCOPE} scope: undo it here, and if this unit really needs it, say so with `submit --outcome needs` so the shared change becomes a unit of its own"
        )
    };
    format!(
        "changed files outside the scope {}: {}. The scope {} may change only {patterns}. {belongs}",
        scope.name,
        outside.join(", "),
        scope.name,
    )
}

#[cfg(test)]
mod tests {
    use super::{Scope, Scopes};

    fn unit_scope(_: &tracker::Unit) -> String {
        String::from("shared")
    }

    fn forge() -> Scopes {
        Scopes::new(
            vec![
                Scope::shared(["src/**", "Cargo.*"]).unwrap(),
                Scope::new("zelda", ["fighters/zelda/**"]).unwrap(),
                Scope::new("link", ["fighters/link/**"]).unwrap(),
                Scope::new("both", ["fighters/link/**", "fighters/both/**"]).unwrap(),
            ],
            unit_scope,
        )
        .unwrap()
    }

    #[test]
    fn checks_run_again_unless_every_file_is_only_another_unit_scopes() {
        let scopes = forge();
        let table: [(&str, &[&str], bool); 13] = [
            ("zelda", &[], false),
            ("zelda", &["fighters/link/up.json"], false),
            (
                "zelda",
                &["fighters/link/up.json", "fighters/both/x.json"],
                false,
            ),
            ("zelda", &["fighters/zelda/up.json"], true),
            ("zelda", &["src/lib.rs"], true),
            ("zelda", &["Cargo.toml"], true),
            ("zelda", &["README.md"], true),
            ("zelda", &["fighters/link/up.json", "src/lib.rs"], true),
            ("link", &["fighters/both/x.json"], false),
            ("both", &["fighters/link/up.json"], true),
            ("shared", &["fighters/zelda/up.json"], true),
            ("shared", &[], false),
            ("gone", &["fighters/zelda/up.json"], true),
        ];
        for (landing, came_in, again) in table {
            let came_in: Vec<String> = came_in.iter().map(|path| String::from(*path)).collect();
            assert_eq!(
                scopes.checks_run_again(landing, &came_in),
                again,
                "{landing} after {came_in:?}"
            );
        }
    }
}
