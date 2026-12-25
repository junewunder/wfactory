#![allow(unused_imports)]

use test_github::Place;
pub use test_github::{FakeGh, fork_opens_from};

use super::Harness;

impl From<&Harness> for Place {
    fn from(harness: &Harness) -> Place {
        Place {
            dir: harness.dir.path().to_owned(),
            origin: harness.origin.clone(),
            clock: harness.clock.clone(),
        }
    }
}
