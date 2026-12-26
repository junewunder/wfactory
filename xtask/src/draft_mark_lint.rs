use std::path::Path;

use anyhow::{Context, bail};

use crate::files;

const MARK: &str = include_str!("../../crates/mining/src/mark.txt").trim_ascii_end();
const HOLD_THE_MARK_ITSELF: [&str; 2] =
    ["crates/mining/src/mark.txt", "crates/mining/tests/drafted"];

fn marked_lines(content: &[u8]) -> Vec<usize> {
    content
        .split(|byte| *byte == b'\n')
        .enumerate()
        .filter(|(_, line)| {
            line.windows(MARK.len())
                .any(|words| words == MARK.as_bytes())
        })
        .map(|(at, _)| at + 1)
        .collect()
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let mut found = Vec::new();
    for path in files::tracked_and_new(root)? {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        if HOLD_THE_MARK_ITSELF
            .iter()
            .any(|held| relative.starts_with(held))
        {
            continue;
        }
        let content =
            std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        found.extend(
            marked_lines(&content)
                .into_iter()
                .map(|line| format!("{}:{line}", relative.display())),
        );
    }
    if found.is_empty() {
        return Ok(());
    }
    bail!(
        "a draft of friction fix still holds a part that a person must write. Write what the words after {MARK} ask for in place of the whole text, or delete the draft:\n{}",
        found.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::{HOLD_THE_MARK_ITSELF, MARK, check};
    use crate::files::tests::Checkout;

    #[test]
    fn a_draft_with_a_mark_left_is_refused_with_each_line_whether_tracked_or_new() {
        let marked = format!("one\n\"{MARK} a program\"\n");
        let checkout = Checkout::on_main(&[("guides/a.md", &marked), ("clean.md", "REPLACE it\n")]);
        checkout.put("src/a.rs", &format!("{marked}{marked}"));
        checkout.put("bytes.bin", "\u{fffd}\n");
        let told = check(checkout.root()).unwrap_err().to_string();
        assert!(
            told.ends_with(":\nguides/a.md:2\nsrc/a.rs:2\nsrc/a.rs:4"),
            "{told}"
        );

        checkout.put("guides/a.md", "one\n");
        checkout.put("src/a.rs", "fn a() {}\n");
        check(checkout.root()).unwrap();
    }

    #[test]
    fn only_the_file_that_says_what_the_mark_is_and_the_drafts_of_a_test_may_hold_it() {
        let [itself, drafts] = HOLD_THE_MARK_ITSELF;
        let of_a_test = format!("{drafts}/check.rs");
        let checkout = Checkout::on_main(&[(itself, MARK), (&of_a_test, MARK)]);
        check(checkout.root()).unwrap();
        checkout.put("crates/mining/tests/fix.rs", MARK);
        assert!(check(checkout.root()).is_err());
    }
}
