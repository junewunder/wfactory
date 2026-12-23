use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    Ignored,
}

#[derive(Debug, Default)]
pub struct Results {
    tests: Vec<(String, Outcome)>,
    pub errors: Vec<(PathBuf, usize)>,
    unbuilt: Vec<String>,
}

impl Results {
    pub fn read(output: &str) -> Results {
        let mut results = Results::default();
        let mut in_an_error = false;
        for line in output.lines() {
            results.tests.extend(result(line));
            if line.starts_with("error") {
                in_an_error = true;
                if line.starts_with("error: could not compile ") {
                    results.unbuilt.push(line.to_owned());
                }
            } else if line.is_empty() || line.starts_with("warning") {
                in_an_error = false;
            } else if in_an_error && let Some(at) = line.trim_start().strip_prefix("--> ") {
                results.errors.extend(place(at));
                in_an_error = false;
            }
        }
        results
    }

    pub fn of(&self, name: &str, by_case: bool) -> Vec<Outcome> {
        self.tests
            .iter()
            .filter(|(printed, _)| {
                printed.strip_prefix(name).is_some_and(|rest| {
                    rest.is_empty()
                        || rest == " - should panic"
                        || (by_case && rest.starts_with("::"))
                })
            })
            .map(|(_, outcome)| *outcome)
            .collect()
    }

    pub fn could_not_build_test_target(&self, target: &str) -> bool {
        let named = format!("(test \"{target}\")");
        self.unbuilt.iter().any(|line| line.contains(&named))
    }
}

fn result(line: &str) -> Option<(String, Outcome)> {
    let (name, said) = line.strip_prefix("test ")?.split_once(" ... ")?;
    let outcome = match said.trim_end() {
        "ok" => Outcome::Passed,
        "FAILED" => Outcome::Failed,
        said if said.split([' ', ',']).next() == Some("ignored") => Outcome::Ignored,
        _ => return None,
    };
    Some((name.to_owned(), outcome))
}

fn place(at: &str) -> Option<(PathBuf, usize)> {
    let mut parts = at.trim_end().rsplitn(3, ':');
    let _column: usize = parts.next()?.parse().ok()?;
    let line = parts.next()?.parse().ok()?;
    Some((PathBuf::from(parts.next()?), line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_are_read_by_whole_name() {
        let results = Results::read(
            "running 5 tests\ntest a::one ... ok\ntest a::one_more ... FAILED\ntest a::two - should panic ... ok\ntest a::three ... ignored, slow\ntest a::four ... noise\ntest a::five::case_1 ... FAILED\ntest result: FAILED. 2 passed\n",
        );
        assert_eq!(results.of("a::one", false), [Outcome::Passed]);
        assert_eq!(results.of("a::two", false), [Outcome::Passed]);
        assert_eq!(results.of("a::three", false), [Outcome::Ignored]);
        assert_eq!(results.of("a::four", false), []);
        assert_eq!(results.of("a::five", false), []);
        assert_eq!(results.of("a::five", true), [Outcome::Failed]);
    }

    #[test]
    fn what_a_test_prints_after_its_name_is_no_result() {
        let results = Results::read(
            "test a ... ok, going on\nFAILED\ntest b ... ok then\nFAILED\ntest c ... FAILED once\nok\ntest d ... ok\r\n",
        );
        for name in ["a", "b", "c"] {
            assert_eq!(results.of(name, false), [], "{name}");
        }
        assert_eq!(results.of("d", false), [Outcome::Passed]);
    }

    #[test]
    fn an_error_is_placed_where_it_first_points_and_a_warning_is_not_one() {
        let results = Results::read(
            "warning: unused\n --> src/a.rs:1:1\n\nerror[E0425]: cannot find `x`\n  --> tests/b.rs:12:5\n   |\nnote: here\n  --> src/c.rs:3:1\n\nerror: could not compile `toy` (test \"b\") due to 1 previous error\nwarning: build failed\n --> src/d.rs:1:1\n",
        );
        assert_eq!(results.errors, [(PathBuf::from("tests/b.rs"), 12)]);
        assert!(results.could_not_build_test_target("b"));
        assert!(!results.could_not_build_test_target("a"));
    }
}
