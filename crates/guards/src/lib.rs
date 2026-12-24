#![deny(clippy::print_stdout, clippy::print_stderr)]

mod git;
mod git_words;
pub mod kept;
pub mod no_verify;
pub mod uncommitted;

use wf::guard::Guard;

pub fn all() -> Vec<Guard> {
    vec![no_verify::guard(), uncommitted::guard()]
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_guard_here_is_whole_and_right_about_its_own_examples() {
        assert_eq!(wf::guard::faults(&super::all()), [""; 0]);
    }
}
