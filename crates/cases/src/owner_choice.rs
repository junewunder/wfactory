use std::collections::BTreeSet;

use anyhow::ensure;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OwnerChoice {
    pub(crate) kind: ChoiceKind,
    options: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ChoiceKind {
    Unresolved,
    Answered,
    Delegated,
}

impl OwnerChoice {
    pub(crate) fn refuse_without_two_options(&self) -> anyhow::Result<()> {
        let named: BTreeSet<&str> = self.options.iter().map(|name| name.trim()).collect();
        ensure!(
            named.len() >= 2 && named.len() == self.options.len() && !named.contains(""),
            "its owner_choice has the options {:?}: name each option the operator has once, and at least two",
            self.options
        );
        Ok(())
    }
}
