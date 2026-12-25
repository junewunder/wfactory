#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod earlier_edits;
pub mod forced_push;
mod git;
mod git_words;
pub mod kept;
pub mod killing;
pub mod no_verify;
pub mod packs;
pub mod switched_checkout;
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
        forced_push::guard(),
        switched_checkout::guard(),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_guard_here_is_whole_and_right_about_its_own_examples() {
        assert_eq!(wf::guard::faults(&super::all()), [""; 0]);
    }
}
