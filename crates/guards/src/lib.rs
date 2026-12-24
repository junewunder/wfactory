pub mod no_verify;

use wf::guard::Guard;

pub fn all() -> Vec<Guard> {
    vec![no_verify::guard()]
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_guard_here_is_whole_and_right_about_its_own_examples() {
        assert_eq!(wf::guard::faults(&super::all()), [""; 0]);
    }
}
