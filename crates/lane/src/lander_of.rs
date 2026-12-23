use tracker::LanderTakes;

use crate::scope::{SHARED_SCOPE, Scopes};
use crate::{Error, lander_gone};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanderOf {
    Branch,
    SharedScope,
    UnitScope(String),
}

impl LanderOf {
    pub fn chosen(scopes: Option<&Scopes>, scope: Option<&str>) -> Result<LanderOf, Error> {
        match (scopes, scope) {
            (None, None) => Ok(LanderOf::Branch),
            (None, Some(scope)) => Err(Error::LanderScopeWithoutScopes {
                scope: scope.to_owned(),
            }),
            (Some(scopes), None) => Err(Error::LanderNeedsScope {
                names: scopes.names().join(", "),
            }),
            (Some(_), Some(SHARED_SCOPE)) => Ok(LanderOf::SharedScope),
            (Some(scopes), Some(scope)) => match scopes.named(scope) {
                Some(_) => Ok(LanderOf::UnitScope(scope.to_owned())),
                None => Err(Error::NoScopeNamed {
                    named: scope.to_owned(),
                    names: scopes.names().join(", "),
                }),
            },
        }
    }

    pub fn taking(scopes: Option<&Scopes>, candidates_scope: Option<&str>) -> LanderOf {
        let Some(scopes) = scopes else {
            return LanderOf::Branch;
        };
        candidates_scope
            .filter(|scope| *scope != SHARED_SCOPE && scopes.named(scope).is_some())
            .map_or(LanderOf::SharedScope, |scope| {
                LanderOf::UnitScope(scope.to_owned())
            })
    }

    pub fn scope(&self) -> Option<&str> {
        match self {
            LanderOf::Branch => None,
            LanderOf::SharedScope => Some(SHARED_SCOPE),
            LanderOf::UnitScope(scope) => Some(scope),
        }
    }

    pub fn holder(&self) -> String {
        tracker::lander_holder(self.scope())
    }

    pub fn goes_alone(&self) -> bool {
        !matches!(self, LanderOf::UnitScope(_))
    }

    pub fn takes(&self, scopes: Option<&Scopes>) -> LanderTakes {
        match self {
            LanderOf::Branch => LanderTakes::Every,
            LanderOf::SharedScope => LanderTakes::Shared {
                named: scopes
                    .map(|scopes| scopes.names().into_iter().map(String::from).collect())
                    .unwrap_or_default(),
            },
            LanderOf::UnitScope(scope) => LanderTakes::Scope(scope.clone()),
        }
    }

    pub fn is_quiet(&self, store: &mut store::Store, now: jiff::Timestamp) -> Result<bool, Error> {
        match self {
            LanderOf::Branch | LanderOf::SharedScope => {
                crate::lander::nothing_on_its_way(store, now)
            }
            LanderOf::UnitScope(scope) => Ok(!tracker::scopes_to_land(store.sql()?)?
                .iter()
                .any(|waiting| waiting.as_deref() == Some(scope.as_str()))),
        }
    }
}

pub(crate) fn lander_seems_gone(
    state_dir: &std::path::Path,
    branch: &str,
    lander: Option<&str>,
) -> bool {
    match lander_gone(state_dir, branch, lander) {
        Ok(gone) => gone,
        Err(error) => {
            tracing::warn!(
                name: "branch.lander_probe_failed",
                branch,
                lander,
                why = %error,
                "branch.lander_probe_failed"
            );
            false
        }
    }
}
