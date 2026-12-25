use std::path::Path;

use anyhow::bail;

use crate::files;
use crate::test_items::{Word, regions, words};

const LANE: &str = "crates/lane/src";
const BUILDS_ENDINGS: &str = "crates/lane/src/ending.rs";

pub const MESSAGE: &str = "wf ends an attempt here without saying for which cause, so status cannot count the units it hits together: build the outcome with cx.cant, cx.hand_back, cx.give_up or endings.aside, call the tracker's method that ends in _with_cause, and name the cause with a variant of EndedBy in crates/lane/src/ending.rs";

const ENDINGS: [&str; 3] = ["Cant", "HandedBack", "SetAside"];
const ANY_ENDING: [&str; 2] = ["{", "*"];
const NO_CAUSE: [&str; 2] = ["Unclassified", "default"];
const TAKES_NO_CAUSE: [&str; 8] = [
    "escalate",
    "let_go",
    "lose",
    "put_back",
    "put_back_not_counted",
    "refuse",
    "release",
    "set_aside",
];
const FOLLOWS_A_PATTERN: [&str; 3] = ["=", "|", "if"];

fn matching_brace(from_the_brace: &[Word<'_>]) -> Option<usize> {
    let mut depth = 0usize;
    from_the_brace.iter().position(|word| {
        match word.text {
            "{" => depth += 1,
            "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth == 0
    })
}

fn is_a_pattern(from_the_brace: &[Word<'_>]) -> bool {
    let Some(end) = matching_brace(from_the_brace) else {
        return false;
    };
    let leaves_fields_out = matches!(
        &from_the_brace[..end],
        [.., first, second] if first.text == "." && second.text == "."
    );
    let next = from_the_brace[end + 1..]
        .iter()
        .find(|word| word.text != ")");
    leaves_fields_out || next.is_some_and(|word| FOLLOWS_A_PATTERN.contains(&word.text))
}

fn names_no_cause(from: &[Word<'_>]) -> bool {
    let texts: Vec<&str> = from.iter().take(4).map(|word| word.text).collect();
    match texts[..] {
        ["Outcome", ":", ":", what] if ANY_ENDING.contains(&what) => true,
        ["Outcome", ":", ":", what] if ENDINGS.contains(&what) => !is_a_pattern(&from[4..]),
        ["Cause", ":", ":", what] => NO_CAUSE.contains(&what),
        [".", method, "(", argument] => TAKES_NO_CAUSE.contains(&method) && argument != ")",
        _ => false,
    }
}

pub fn without_a_cause(source: &str) -> Vec<usize> {
    let words = words(source);
    let tests = regions(source).tests;
    let mut lines: Vec<usize> = (0..words.len())
        .filter(|at| !tests.iter().any(|region| words[*at].starts_in(region)))
        .filter(|at| names_no_cause(&words[*at..]))
        .map(|at| words[at].line_in(source))
        .collect();
    lines.dedup();
    lines
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let mut places = Vec::new();
    for path in files::with_extension(root, "rs")? {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        if !relative.starts_with(LANE) || relative == Path::new(BUILDS_ENDINGS) {
            continue;
        }
        let source = std::fs::read_to_string(&path)?;
        places.extend(
            without_a_cause(&source)
                .into_iter()
                .map(|line| format!("{}:{line}", relative.display())),
        );
    }
    if places.is_empty() {
        return Ok(());
    }
    bail!("{}: {MESSAGE}", places.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ending_built_or_written_without_a_cause_is_found() {
        for ending in [
            "return Ok(Outcome::Cant { why });",
            "let ended = Some(crate::Outcome::HandedBack { why: format!(\"{a}\") });",
            "match said { Said::Lost { how } => Outcome::HandedBack { why: how }, }",
            "Ok(Outcome::SetAside { note: closed(&opened[1..]) })",
            "use crate::Outcome::*;",
            "use crate::Outcome::{Cant, HandedBack};",
            "let cause = Cause::Unclassified;",
            "let cause = tracker::Cause::default();",
            "tracker.escalate(id, attempt, &why, now)?;",
            "Tracker::new(store)\n.set_aside(id, attempt, &why, now)?;",
            "tracker.release(id, attempt, &why, now)?;",
        ] {
            assert_eq!(without_a_cause(ending).len(), 1, "{ending}");
        }
    }

    #[test]
    fn a_pattern_an_ending_with_a_cause_and_a_test_are_not_found() {
        for fine in [
            "match ended { Ok(Outcome::Cant { why }) => why, Ok(Outcome::SetAside { .. }) => a }",
            "match ended { Outcome::Cant { why } | Outcome::HandedBack { why } => why }",
            "match ended { Outcome::Cant { why } if why.is_empty() => why }",
            "if let Outcome::Cant { why } = &ended {}",
            "if matches!(ended, Ok(Outcome::HandedBack { .. })) {}",
            "return Ok(self.cant(EndedBy::MergeRefused, why));",
            "return Ok(Outcome::Needs { question });",
            "tracker.escalate_with_cause(id, attempt, &why, cause, now)?;",
            "Ok(self.set_aside()?.filed)",
            "#[cfg(test)]\nmod tests { fn f() { Outcome::Cant { why }; } }",
        ] {
            assert!(without_a_cause(fine).is_empty(), "{fine}");
        }
    }

    #[test]
    fn a_new_ending_in_the_lane_is_refused_with_its_place_and_the_function_to_use() {
        let root = tempfile::tempdir().unwrap();
        let ending = "fn f() -> Outcome {\n    Outcome::Cant { why }\n}\n";
        for relative in [
            "crates/lane/src/new.rs",
            BUILDS_ENDINGS,
            "crates/lane/tests/a.rs",
            "crates/a/src/program.rs",
        ] {
            let path = root.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, ending).unwrap();
        }
        files::tests::git(root.path(), &["init", "-q"]).unwrap();
        assert_eq!(
            check(root.path()).unwrap_err().to_string(),
            format!("crates/lane/src/new.rs:2: {MESSAGE}")
        );
        assert!(MESSAGE.contains("cx.cant"));
    }
}
