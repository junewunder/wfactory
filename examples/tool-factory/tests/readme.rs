#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

const README: &str = include_str!("../../../README.md");
const EXAMPLE: &str = include_str!("../src/main.rs");
const SAMPLE_STARTS: &str = "fn write_notes(";
const NEW_FORM: &str = "The last try did not pass: {findings}\")";
const OLD_FORM: &str = "The check {} failed ({}).\", findings.check, findings.why)";

fn sample(readme: &str) -> &str {
    readme
        .split("```rust\n")
        .skip(1)
        .filter_map(|after| after.split("```").next())
        .find(|code| code.starts_with(SAMPLE_STARTS))
        .unwrap_or_else(|| panic!("README.md has no rust block that starts with {SAMPLE_STARTS}"))
}

fn without_layout(code: &str) -> String {
    let mut packed: String = code.split_whitespace().collect();
    for closer in ["}", ")", "]"] {
        packed = packed.replace(&format!(",{closer}"), closer);
    }
    packed
}

fn pieces_between_comments(sample: &str) -> Vec<String> {
    let mut pieces = vec![String::new()];
    for line in sample.lines() {
        if line.trim_start().starts_with("//") {
            pieces.push(String::new());
        } else if let Some(piece) = pieces.last_mut() {
            piece.push_str(line);
            piece.push('\n');
        }
    }
    pieces
}

fn matches_the_example(readme: &str, example: &str) -> Result<(), String> {
    let example = without_layout(example);
    let mut rest = example.as_str();
    for piece in pieces_between_comments(sample(readme)) {
        let packed = without_layout(&piece);
        let packed = packed.trim_end_matches(',');
        let Some((_, after)) = rest.split_once(packed) else {
            return Err(format!(
                "README.md's sample is cut from write_notes in examples/tool-factory/src/main.rs, which does not hold this part of it, in this order: make the two the same, or put a // comment in the README where it leaves code out\n{piece}"
            ));
        };
        rest = after;
    }
    Ok(())
}

#[test]
fn the_readmes_program_is_the_examples_with_only_what_its_comments_stand_for_left_out() {
    matches_the_example(README, EXAMPLE).unwrap_or_else(|wrong| panic!("{wrong}"));
}

#[test]
fn a_change_to_only_the_readme_or_only_the_example_is_refused() {
    let old = |text: &str| {
        assert!(text.contains(NEW_FORM), "{NEW_FORM} is in neither text");
        text.replace(NEW_FORM, OLD_FORM)
    };
    for (readme, example) in [
        (old(README), EXAMPLE.to_owned()),
        (README.to_owned(), old(EXAMPLE)),
    ] {
        let wrong = matches_the_example(&readme, &example).unwrap_err();
        assert!(wrong.contains("Verdict::Fail(findings)"), "{wrong}");
    }
    matches_the_example(&old(README), &old(EXAMPLE)).unwrap_or_else(|wrong| panic!("{wrong}"));
}
