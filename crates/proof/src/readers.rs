mod pytest;
mod reported;
mod rust;
mod script;

pub use reported::{Checkout, ReportedTests, TOOLS, Tool};
pub use rust::{Found, RustTests};

use crate::new_tests::{Added, Reading, Why};
use crate::result_lines::Result as Line;

pub struct Runs<'o> {
    pub with: &'o str,
    pub base: Option<&'o str>,
    pub without: Option<&'o str>,
}

pub trait ReadsTests {
    fn asks_for_the_base(&self, with: &str) -> bool;

    fn added(&self, runs: &Runs<'_>) -> Vec<Added>;
}

fn reading_of(times: usize, without: &[Line]) -> Option<Reading> {
    let all = |wanted: Line| without.iter().all(|result| *result == wanted);
    Some(if without.is_empty() {
        return None;
    } else if without.len() < times {
        Reading::CouldNotTell(Why::SeveralOfThatName)
    } else if all(Line::Failed) {
        Reading::FailsWithout
    } else if all(Line::Ok) {
        Reading::PassesEitherWay
    } else if times > 1 {
        Reading::CouldNotTell(Why::SeveralOfThatName)
    } else {
        Reading::CouldNotTell(Why::UnclearWithoutTheChange)
    })
}
