#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod default_branch;
pub mod earlier_edits;
pub mod forced_push;
pub mod generated;
mod git;
mod git_words;
pub mod heavy;
pub mod kept;
pub mod killing;
pub mod lost_tests;
pub mod no_verify;
pub mod packs;
mod patterns;
pub mod removal;
pub mod shared_stash;
pub mod switch_off;
pub mod switched_checkout;
pub mod tried;
pub mod uncommitted;
pub mod waiting;

use wf::guard::Guard;

pub fn all() -> Vec<Guard> {
    vec![
        no_verify::guard(),
        uncommitted::guard(),
        earlier_edits::untouched(),
        earlier_edits::mixed(),
        killing::guard(),
        heavy::guard::<heavy::NoneListed>(),
        shared_stash::guard(),
        forced_push::guard(),
        waiting::guard(),
        switch_off::guard(),
        removal::guard(),
        switched_checkout::guard(),
        generated::guard(),
        lost_tests::guard(),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_guard_here_is_whole_and_right_about_its_own_examples() {
        let mut guards = super::all();
        guards.push(super::switch_off::harness_source(&["harness/src/", "a.rs"]));
        guards.push(super::default_branch::guard());
        assert_eq!(wf::guard::faults(&guards), [""; 0]);
    }
}
