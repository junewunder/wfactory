use std::path::Path;

use anyhow::{Context, bail};

use crate::files;

const MARKS: [&[u8]; 3] = [b"<<<<<<<", b"|||||||", b">>>>>>>"];

fn marked_lines(content: &[u8]) -> Vec<usize> {
    content
        .split(|byte| *byte == b'\n')
        .enumerate()
        .filter(|(_, line)| is_mark(line))
        .map(|(at, _)| at + 1)
        .collect()
}

fn is_mark(line: &[u8]) -> bool {
    MARKS.iter().any(|mark| {
        line.strip_prefix(*mark)
            .is_some_and(|label| label.first().is_none_or(u8::is_ascii_whitespace))
    })
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let mut found = Vec::new();
    for path in files::tracked(root)? {
        let content =
            std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        let relative = path.strip_prefix(root).unwrap_or(&path).display();
        found.extend(
            marked_lines(&content)
                .into_iter()
                .map(|line| format!("{relative}:{line}")),
        );
    }
    if found.is_empty() {
        return Ok(());
    }
    bail!(
        "a mark of a merge conflict was left at the start of a line. Resolve the conflict there, keeping what both sides meant, and remove its marks, the ======= between the sides too. Indent a mark that is meant to be in the file:\n{}",
        found.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::check;
    use crate::files::tests::Checkout;

    fn refused(files: &[(&str, &str)]) -> Vec<String> {
        let checkout = Checkout::on_main(files);
        check(checkout.root()).err().map_or(Vec::new(), |error| {
            let told = error.to_string();
            assert!(told.contains("Resolve the conflict there"), "{told}");
            told.lines().skip(1).map(String::from).collect()
        })
    }

    #[test]
    fn a_mark_left_in_any_kind_of_file_is_refused_with_its_line() {
        assert_eq!(
            refused(&[
                ("docs/guide.md", "# Guide\n\n<<<<<<< HEAD\nours\n"),
                ("limits.toml", "a = 1\n||||||| 0123abc\n"),
                ("run", "one\r\n<<<<<<<\r\ntwo\r\n"),
                ("tool.py", "a = 1\nb = 2\nc = 3\n>>>>>>> origin/main"),
            ]),
            ["docs/guide.md:3", "limits.toml:2", "run:2", "tool.py:4"]
        );
    }

    #[test]
    fn every_mark_of_a_conflict_is_listed_at_once() {
        assert_eq!(
            refused(&[(
                "a.md",
                "<<<<<<< HEAD\na\n||||||| 0123abc\nb\n=======\nc\n>>>>>>> main\n"
            )]),
            ["a.md:1", "a.md:3", "a.md:7"]
        );
    }

    #[test]
    fn a_heading_underlined_and_a_mark_inside_a_line_pass() {
        for clean in [
            "Heading\n=======\n",
            "Heading\n==========\n",
            "    \"a\\n<<<<<<< HEAD\\nb\\n\",\n",
            " <<<<<<< HEAD\n",
            "<<<<<<\n<<<<<<<<\n>>>>>>>>>>\n<<<<<<<HEAD\n",
        ] {
            assert!(refused(&[("a.md", clean)]).is_empty(), "{clean:?}");
        }
    }

    #[test]
    fn an_untracked_a_deleted_and_a_file_that_is_not_utf_8_do_not_stop_the_lint() {
        let checkout = Checkout::on_main(&[("gone.md", "gone\n"), ("z.md", "clean\n")]);
        std::fs::write(checkout.root().join("bytes.bin"), b"\xff\xfe\x00\n\xff").unwrap();
        checkout.commit();
        std::fs::remove_file(checkout.root().join("gone.md")).unwrap();
        checkout.put("notes.md", "<<<<<<< HEAD\n");
        check(checkout.root()).unwrap();

        checkout.put("z.md", "clean\n>>>>>>> main\n");
        let told = check(checkout.root()).unwrap_err().to_string();
        assert!(told.ends_with(":\nz.md:2"), "{told}");
    }
}
