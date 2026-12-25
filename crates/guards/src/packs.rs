use wf::guard::{Guard, Pack};

use crate::{earlier_edits, killing, no_verify, uncommitted};

pub fn everyday() -> Pack {
    pack(
        "everyday",
        [no_verify::guard(), uncommitted::guard(), killing::guard()],
    )
}

pub fn shared_checkout() -> Pack {
    pack(
        "shared-checkout",
        [
            uncommitted::guard(),
            earlier_edits::untouched(),
            earlier_edits::mixed(),
            killing::guard(),
        ],
    )
}

pub fn pull_requests() -> Pack {
    pack(
        "pull-requests",
        [
            no_verify::guard(),
            earlier_edits::untouched(),
            earlier_edits::mixed(),
        ],
    )
}

fn pack(name: &str, guards: impl Into<Vec<Guard>>) -> Pack {
    Pack {
        name: name.to_owned(),
        guards: guards.into(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const LEFT_TO_THE_REPOSITORY: [&str; 0] = [];

    #[test]
    fn every_ready_made_guard_is_in_a_pack_or_named_as_the_repositorys_own_choice() {
        let in_a_pack: BTreeSet<String> = [everyday(), shared_checkout(), pull_requests()]
            .into_iter()
            .flat_map(|pack| pack.guards)
            .map(|guard| guard.name)
            .collect();
        let in_none: Vec<String> = crate::all()
            .into_iter()
            .map(|guard| guard.name)
            .filter(|name| !in_a_pack.contains(name))
            .collect();
        assert_eq!(
            in_none, LEFT_TO_THE_REPOSITORY,
            "put a new guard into the packs it suits, or name it in LEFT_TO_THE_REPOSITORY"
        );
    }
}
