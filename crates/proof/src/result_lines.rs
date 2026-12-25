use std::collections::BTreeMap;

const SHOULD_PANIC: &str = " - should panic";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Result {
    Ok,
    Failed,
    Ignored,
    Unread,
}

pub struct Results<'a>(BTreeMap<&'a str, Vec<Result>>);

impl<'a> Results<'a> {
    pub fn read(output: &'a str) -> Results<'a> {
        let mut found: BTreeMap<&str, Vec<Result>> = BTreeMap::new();
        for line in output.lines() {
            let Some((name, result)) = line
                .strip_prefix("test ")
                .and_then(|line| line.split_once(" ..."))
            else {
                continue;
            };
            let name = name.strip_suffix(SHOULD_PANIC).unwrap_or(name);
            found.entry(name).or_default().push(match result.trim() {
                "ok" => Result::Ok,
                "FAILED" => Result::Failed,
                said if said.split([' ', ',']).next() == Some("ignored") => Result::Ignored,
                _ => Result::Unread,
            });
        }
        Results(found)
    }

    pub fn names(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.0.keys().copied()
    }

    pub fn of(&self, name: &str) -> &[Result] {
        self.0.get(name).map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::{Result, Results};

    #[test]
    fn each_kind_of_line_is_read_and_a_line_without_a_verdict_is_no_pass() {
        let results = Results::read(
            "running 6 tests\ntest a::one ... ok\r\ntest two ... FAILED\ntest boom - should panic ... ok\ntest left ... ignored, slow\ntest loud ... said\nok\ntest slow has been running for over 60 seconds\ntest result: ok. 1 passed\n",
        );
        assert_eq!(
            results.names().collect::<Vec<_>>(),
            ["a::one", "boom", "left", "loud", "two"]
        );
        for (name, read) in [
            ("a::one", vec![Result::Ok]),
            ("boom", vec![Result::Ok]),
            ("left", vec![Result::Ignored]),
            ("loud", vec![Result::Unread]),
            ("two", vec![Result::Failed]),
            ("slow", vec![]),
        ] {
            assert_eq!(results.of(name), read, "{name}");
        }
    }
}
