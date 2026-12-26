use std::path::PathBuf;

use super::{ReadsTests, Runs, reading_of};
use crate::new_tests::{Added, Reading, TESTS, Why};
use crate::result_lines::{Result as Line, Results};
use crate::rust_source::TestFunction;

const SOURCES: &str = "src";

pub struct Found {
    pub file: PathBuf,
    pub function: TestFunction,
    pub taken_back: bool,
}

pub struct RustTests<'c>(pub &'c [Found]);

impl ReadsTests for RustTests<'_> {
    fn asks_for_the_base(&self, _with: &str) -> bool {
        false
    }

    fn added(&self, runs: &Runs<'_>) -> Vec<Added> {
        let with = Results::read(runs.with);
        let without = runs.without.map(Results::read);
        self.0
            .iter()
            .map(|test| Added {
                file: test.file.clone(),
                name: test.function.name.clone(),
                reading: match test.passed_in(&with) {
                    Err(why) => Reading::CouldNotTell(why),
                    Ok(_) if test.taken_back => Reading::CouldNotTell(Why::TakenBackToo),
                    Ok(name) => match &without {
                        None => Reading::PassesEitherWay,
                        Some(without) => reading_of(with.of(name).len(), without.of(name))
                            .unwrap_or(Reading::DoesNotBuildWithout),
                    },
                },
            })
            .collect()
    }
}

enum Printed {
    As(String),
    EndingIn(String),
}

impl Found {
    fn printed(&self) -> Printed {
        let shown = self.file.with_extension("");
        let mut parts: Vec<String> = shown
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        let named = |modules: &[String]| {
            let mut path = modules.to_vec();
            path.push(self.function.name.clone());
            path.join("::")
        };
        let last_of =
            |parts: &[String], folder: &str| parts.iter().rposition(|part| part == folder);
        if let Some(at) = last_of(&parts, SOURCES) {
            let mut modules = parts.split_off(at + 1);
            if modules.first().is_some_and(|first| first == "bin") {
                modules.drain(..modules.len().min(2));
            }
            let is_a_root = modules.len() == 1 && matches!(modules[0].as_str(), "lib" | "main");
            let is_a_folders = modules.last().is_some_and(|last| last == "mod");
            if is_a_root || is_a_folders {
                modules.pop();
            }
            return Printed::As(named(&modules));
        }
        if let Some(at) = last_of(&parts, TESTS) {
            let mut modules = parts.split_off(at + 1);
            if modules.len() == 1 || (modules.len() == 2 && modules[1] == "main") {
                return Printed::As(named(&[]));
            }
            if modules.last().is_some_and(|last| last == "mod") {
                modules.pop();
            }
            return Printed::EndingIn(named(&modules[modules.len().saturating_sub(1)..]));
        }
        Printed::EndingIn(named(&[]))
    }

    fn passed_in<'a>(&self, with: &Results<'a>) -> Result<&'a str, Why> {
        let printed = self.printed();
        let mut names = with.names().filter(|name| match &printed {
            Printed::As(whole) => name == whole,
            Printed::EndingIn(end) => name
                .strip_suffix(end.as_str())
                .is_some_and(|before| before.is_empty() || before.ends_with("::")),
        });
        let name = names.next().ok_or(Why::NoResultWithTheChange)?;
        if names.next().is_some() {
            return Err(Why::SeveralOfThatName);
        }
        let results = with.of(name);
        if results.iter().any(|result| *result != Line::Ok) {
            return Err(Why::DoesNotPassWithTheChange);
        }
        Ok(name)
    }
}
