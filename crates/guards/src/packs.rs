use wf::guard::{Guard, Pack};

use crate::{
    default_branch, earlier_edits, forced_push, generated, killing, lost_tests, machine_install,
    no_verify, no_way_back, others_work, persons_settings, private_words, pushed_commits, removal,
    sent_secret, shared_stash, switch_off, switched_checkout, uncommitted, waiting,
};

pub fn everyday() -> Pack {
    pack(
        "everyday",
        [
            no_verify::guard(),
            uncommitted::guard(),
            killing::guard(),
            removal::guard(),
            shared_stash::guard(),
            others_work::guard(),
            forced_push::guard(),
            pushed_commits::guard(),
            waiting::guard(),
            switch_off::guard(),
            switched_checkout::guard(),
            sent_secret::guard(),
            private_words::guard(),
            generated::guard(),
            lost_tests::guard(),
            no_way_back::guard(),
            persons_settings::guard(),
            machine_install::guard(),
        ],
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
            removal::guard(),
            shared_stash::guard(),
            others_work::guard(),
            switch_off::guard(),
            switched_checkout::guard(),
            sent_secret::guard(),
            private_words::guard(),
            generated::guard(),
            lost_tests::guard(),
        ],
    )
}

pub fn pull_requests() -> Pack {
    pack(
        "pull-requests",
        [
            no_verify::guard(),
            forced_push::guard(),
            pushed_commits::guard(),
            default_branch::guard(),
            earlier_edits::untouched(),
            earlier_edits::mixed(),
            switch_off::guard(),
            sent_secret::guard(),
            private_words::guard(),
            generated::guard(),
            lost_tests::guard(),
            no_way_back::guard(),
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
    use std::path::PathBuf;

    use super::*;

    const SAYS_IT_DID_NOT_RUN: &str = concat!("\"Not", " run");
    const LEFT_TO_THE_REPOSITORY: &[&str] = &[crate::heavy::NAME];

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

    #[test]
    fn no_advice_says_the_call_did_not_run_since_a_softened_guard_lets_it_through() {
        let mut folders = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut read = 0;
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let source = std::fs::read_to_string(&path).unwrap();
                assert!(
                    !source.contains(SAYS_IT_DID_NOT_RUN),
                    "{} says a call did not run: say what the call would do, which stays true when a factory softens the guard",
                    path.display()
                );
                read += 1;
            }
        }
        assert!(read > 1);
    }
}
