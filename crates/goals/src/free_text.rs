use std::fmt::{Display, Formatter};
use std::path::Path;
use std::sync::LazyLock;

pub use lane::Places;
use serde::{Deserialize, Serialize};

const MOST_CHARS: usize = 500;
const MOST_BRIEF_CHARS: usize = 240;
const CUT: char = '…';

static NO_PLACES: LazyLock<Result<Places, String>> =
    LazyLock::new(|| Places::of(Path::new(""), None).map_err(|error| error.to_string()));

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct FreeText(String);

impl TryFrom<String> for FreeText {
    type Error = &'static str;

    fn try_from(kept: String) -> Result<FreeText, &'static str> {
        let places = NO_PLACES.as_ref().map_err(String::as_str)?;
        Ok(FreeText::of(&kept, places))
    }
}

impl FreeText {
    pub(crate) fn of(text: &str, places: &Places) -> FreeText {
        FreeText(cut(&places.first_line_without_paths(text), MOST_CHARS))
    }

    pub(crate) fn spaced_as_written(text: &str, places: &Places) -> FreeText {
        let line = places.first_line(text, |line| {
            line.replace(|c: char| c.is_control(), " ")
                .trim()
                .to_owned()
        });
        FreeText(cut(&places.without_paths(&line), MOST_CHARS))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn brief(&self) -> String {
        cut(&self.0, MOST_BRIEF_CHARS)
    }
}

impl Display for FreeText {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn cut(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let kept: String = text.chars().take(most - 1).collect();
    let whole_words = kept.rfind(' ').map_or(kept.as_str(), |end| &kept[..end]);
    format!("{whole_words}{CUT}")
}

#[cfg(test)]
mod tests {
    use lane::PATH_OUTSIDE_THE_CHECKOUT as OUTSIDE;

    use super::*;

    const ROOT: &str = "/home/ada/hall";
    const STATE: &str = "/home/ada/hall/.wf";

    fn shown(text: &str) -> String {
        let places = Places::of(Path::new(STATE), Some(Path::new(ROOT))).unwrap();
        FreeText::of(text, &places).to_string()
    }

    #[test]
    fn a_path_inside_the_checkout_or_a_units_tree_is_told_from_its_root() {
        for (text, said) in [
            ("at /home/ada/hall/src/a.rs:12:5.", "at src/a.rs:12:5."),
            (
                "--> /home/ada/hall/.wf/work/unit-6-a1/src/a.rs:3",
                "--> src/a.rs:3",
            ),
            (
                "/home/ada/hall/.wf/landing/unit-6-a1/a and /home/ada/hall/.wf/base/unit-6-a12/b",
                "a and b",
            ),
            ("main in /home/ada/hall.", "main in the checkout."),
            (
                "`/home/ada/hall/.wf/work/unit-6-a1`: gone",
                "`the checkout`: gone",
            ),
            ("-I/home/ada/hall//include", "-Iinclude"),
        ] {
            assert_eq!(shown(text), said, "{text:?}");
        }
    }

    #[test]
    fn a_path_outside_the_checkout_is_replaced_whole_wherever_it_stands() {
        for (text, before, after) in [
            ("/etc", "", ""),
            ("see /home/ada/.cache/x.log.", "see ", "."),
            ("see /home/ada/hall/.wf/jobs/5.out", "see ", ""),
            ("see /home/ada/hall/.wf/work/unit-6-a1-old/x", "see ", ""),
            ("see /home/ada/hall-two/src", "see ", ""),
            ("see /home/ada/hall/../secret/x", "see ", ""),
            ("see ~/notes/x and", "see ", " and"),
            ("see ~ada/notes", "see ", ""),
            ("(/home/ada/x:3)", "(", ":3)"),
            ("**/home/ada/x**", "**", "**"),
            ("-L/usr/lib", "-L", ""),
            ("--out=/tmp/x", "--out=", ""),
            ("curl -d @/tmp/x", "curl -d @", ""),
            ("open \"/home/ada/My Notes/x\": no", "open \"", "\": no"),
            ("open /home/ada/My\\ Notes/x: no", "open ", ": no"),
            ("said \"no\\n/home/ada/x\"", "said \"no\\n", "\""),
            ("\u{1b}[1m/home/ada/x\u{1b}[0m failed", "", " failed"),
            ("file:///home/ada/x", "file:", ""),
            ("https://o.test/a?in=/home/ada", "https://o.test/a?in=", ""),
        ] {
            assert_eq!(shown(text), format!("{before}{OUTSIDE}{after}"), "{text:?}");
        }
        assert_eq!(
            shown("PATH=/usr/bin:/home/ada/bin"),
            format!("PATH={OUTSIDE}:{OUTSIDE}")
        );
        assert_eq!(
            shown("/home/ada/hall/a=/home/ada/b"),
            format!("a={OUTSIDE}")
        );
    }

    #[test]
    fn what_only_looks_like_a_path_of_the_machine_stays() {
        for text in [
            "https://github.test/o/r/pull/12 and ssh://git@github.test/o/r",
            "crates/goals/src/a.rs, ./a, ../b, crates/*/src and o/r#3",
            "and/or, 1 / 2, ~5/10 and HEAD~2",
            "// a comment",
        ] {
            assert_eq!(shown(text), text);
        }
    }

    #[test]
    fn kept_text_reads_back_as_it_was_and_a_path_put_in_it_since_is_replaced() {
        let read = |kept: &FreeText| -> FreeText {
            serde_json::from_str(&serde_json::to_string(kept).unwrap()).unwrap()
        };
        let places = Places::of(Path::new(STATE), Some(Path::new(ROOT))).unwrap();
        for text in [
            "at /home/ada/hall/src/a.rs:12:5, see /etc/x",
            "https://github.test/o/r/pull/12 and/or `/home/ada/hall`",
            &"word ".repeat(MOST_CHARS),
        ] {
            let told = FreeText::of(text, &places);
            assert_eq!(read(&told), told);
        }
        let altered = FreeText(String::from("see /home/ada/x\nthen"));
        assert_eq!(read(&altered).as_str(), format!("see {OUTSIDE}"));
    }

    #[test]
    fn only_the_first_line_that_says_something_is_kept() {
        for text in [
            "\n \n one  two\nthree",
            "one two\rthree",
            "one two\u{2028}three",
            "one\ttwo\r\nthree",
        ] {
            assert_eq!(shown(text), "one two", "{text:?}");
        }
        assert_eq!(shown(" \n"), "");
    }

    #[test]
    fn text_spaced_as_written_keeps_its_spaces_and_every_other_rule() {
        let places = Places::of(Path::new(STATE), Some(Path::new(ROOT))).unwrap();
        for (text, said) in [
            ("grep 'a  b' c", "grep 'a  b' c"),
            (" \n  \u{1b}[1mgrep\u{1b}[0m  a\tb \nthree", "grep  a b"),
            ("cat  /home/ada/hall/src/a.rs", "cat  src/a.rs"),
            ("cat  /home/ada/x", &format!("cat  {OUTSIDE}")),
        ] {
            let spaced = FreeText::spaced_as_written(text, &places);
            assert_eq!(spaced.as_str(), said, "{text:?}");
        }
        let long = FreeText::spaced_as_written(&"word ".repeat(MOST_CHARS), &places);
        assert!(long.as_str().chars().count() <= MOST_CHARS, "{long}");
    }

    #[test]
    fn a_long_line_is_cut_within_its_bound_with_or_without_spaces() {
        assert_eq!(shown(&"é".repeat(MOST_CHARS)), "é".repeat(MOST_CHARS));
        for text in ["é".repeat(MOST_CHARS + 1), "word ".repeat(MOST_CHARS)] {
            let said = shown(&text);
            assert!(said.ends_with(CUT), "{said}");
            let length = said.chars().count();
            assert!((MOST_CHARS - 5..=MOST_CHARS).contains(&length), "{length}");
        }
        assert!(shown(&"word ".repeat(MOST_CHARS)).ends_with("word…"));
    }
}
