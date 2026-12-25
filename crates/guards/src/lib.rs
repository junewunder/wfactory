#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod earlier_edits;
pub mod forced_push;
mod git;
mod git_words;
pub mod kept;
pub mod killing;
pub mod no_verify;
pub mod packs;
mod patterns;
pub mod removal;
pub mod shared_stash;
pub mod switch_off;
pub mod tried;
pub mod uncommitted;

use wf::guard::Guard;

pub fn all() -> Vec<Guard> {
    vec![
        no_verify::guard(),
        uncommitted::guard(),
        earlier_edits::untouched(),
        earlier_edits::mixed(),
        killing::guard(),
        shared_stash::guard(),
        forced_push::guard(),
        switch_off::guard(),
        removal::guard(),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_guard_here_is_whole_and_right_about_its_own_examples() {
        let mut guards = super::all();
        guards.push(super::switch_off::harness_source(&["harness/src/", "a.rs"]));
        assert_eq!(wf::guard::faults(&guards), [""; 0]);
    }
}
