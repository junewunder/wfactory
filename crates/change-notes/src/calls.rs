use std::collections::BTreeMap;

use anyhow::{Context, bail};

use crate::{File, file_name, number_and_subject};

pub const DIRECTORY: &str = "crates/wf/calls";
pub const GIVES: &str = "What it gives:";
pub const WORTH_IT_FOR: &str = "Worth it for:";
pub const SHORTEST_CALL: &str = "Shortest call:";
pub const MOST_WORDS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallNote<'a> {
    pub number: u32,
    pub method: &'a str,
    pub gives: &'a str,
    pub worth_it_for: &'a str,
    pub shortest_call: &'a str,
}

pub fn read(files: &[File]) -> anyhow::Result<Vec<CallNote<'_>>> {
    let mut notes = files.iter().map(note).collect::<anyhow::Result<Vec<_>>>()?;
    notes.sort_by_key(|note| note.number);
    for pair in notes.windows(2) {
        if let [one, other] = pair
            && one.number == other.number
        {
            bail!(
                "{DIRECTORY} has two notes numbered {}, on {} and on {}: keep the number of the one that landed first and rename the other to the number after the latest",
                one.number,
                one.method,
                other.method
            );
        }
    }
    let mut noted = BTreeMap::new();
    for note in &notes {
        if let Some(earlier) = noted.insert(note.method, note.number) {
            bail!(
                "{DIRECTORY} has two notes on {}, {earlier} and {}: keep one",
                note.method,
                note.number
            );
        }
    }
    Ok(notes)
}

fn note(file: &File) -> anyhow::Result<CallNote<'_>> {
    let name = &file.name;
    let (number, method) = number_and_subject(name).with_context(|| {
        format!(
            "{DIRECTORY}/{name} is not named as a note on a call: name it by its number and the method, such as {}",
            file_name(1, "max_tokens")
        )
    })?;
    let words = file.text.split_whitespace().count();
    if words > MOST_WORDS {
        bail!("{DIRECTORY}/{name} has {words} words: cut it to {MOST_WORDS} or fewer");
    }
    let Some([gives, worth_it_for, shortest_call]) = parts(&file.text) else {
        bail!(
            "{DIRECTORY}/{name} must have three parts, each starting a line, in this order: \"{GIVES}\" with one or two sentences, \"{WORTH_IT_FOR}\" with which factories, and \"{SHORTEST_CALL}\" with the code"
        );
    };
    let shown = [".", "::"].map(|by| format!("{by}{method}("));
    if !shown.iter().any(|call| shortest_call.contains(call)) {
        bail!(
            "{DIRECTORY}/{name} must show a call of .{method}(...) or Factory::{method}(...) after \"{SHORTEST_CALL}\""
        );
    }
    Ok(CallNote {
        number,
        method,
        gives,
        worth_it_for,
        shortest_call,
    })
}

fn parts(text: &str) -> Option<[&str; 3]> {
    let text = text.trim().strip_prefix(GIVES)?;
    let (gives, text) = text.split_once(&format!("\n{WORTH_IT_FOR}"))?;
    let (worth_it_for, call) = text.split_once(&format!("\n{SHORTEST_CALL}"))?;
    let parts = [gives, worth_it_for, call].map(str::trim);
    parts.iter().all(|part| !part.is_empty()).then_some(parts)
}

pub fn is_listed(method: &str, api_listing: &str) -> bool {
    let start = format!("fn Factory::{method}");
    api_listing.lines().any(|line| {
        line.strip_prefix(&start)
            .is_some_and(|rest| rest.starts_with(['(', '<']))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, text: &str) -> File {
        File {
            name: name.to_owned(),
            text: text.to_owned(),
        }
    }

    fn on(name: &str, method: &str) -> File {
        file(
            name,
            &format!("{GIVES} A lamp.\n{WORTH_IT_FOR} dark rooms.\n{SHORTEST_CALL} .{method}(1)\n"),
        )
    }

    fn refusal(files: &[File]) -> String {
        read(files).unwrap_err().to_string()
    }

    #[test]
    fn notes_are_read_in_the_order_of_their_numbers_and_a_removed_one_leaves_a_gap() {
        let files = [on("0003-desk.txt", "desk"), on("0001-lamp.txt", "lamp")];
        let notes = read(&files).unwrap();
        assert_eq!(
            notes[0],
            CallNote {
                number: 1,
                method: "lamp",
                gives: "A lamp.",
                worth_it_for: "dark rooms.",
                shortest_call: ".lamp(1)",
            }
        );
        assert_eq!(notes[1].method, "desk");
    }

    #[test]
    fn a_note_that_says_too_much_or_too_little_is_refused_with_its_fix() {
        let long = on("0001-lamp.txt", "lamp").text + &"very ".repeat(MOST_WORDS);
        for (file, fix) in [
            (on("lamp.txt", "lamp"), "0001-max_tokens.txt"),
            (file("0001-lamp.txt", &long), "cut it to 60"),
            (file("0001-lamp.txt", "A lamp."), "three parts"),
            (
                file(
                    "0001-lamp.txt",
                    "What it gives: a\nWorth it for:\nShortest call: .lamp()",
                ),
                "three parts",
            ),
            (on("0001-lamp.txt", "desk"), "a call of .lamp(...)"),
        ] {
            let said = refusal(&[file]);
            assert!(said.contains(fix), "{said}");
        }
    }

    #[test]
    fn a_function_without_self_is_shown_by_its_path() {
        let text = format!(
            "{GIVES} A lamp.\n{WORTH_IT_FOR} dark rooms.\n{SHORTEST_CALL} Factory::lamp()\n"
        );
        let files = [file("0001-lamp.txt", &text)];
        assert_eq!(read(&files).unwrap()[0].shortest_call, "Factory::lamp()");
    }

    #[test]
    fn two_notes_with_one_number_or_on_one_method_are_refused() {
        let same_number = [on("0001-lamp.txt", "lamp"), on("0001-desk.txt", "desk")];
        assert!(refusal(&same_number).contains("two notes numbered 1"));
        let same_method = [on("0001-lamp.txt", "lamp"), on("0002-lamp.txt", "lamp")];
        assert!(refusal(&same_method).contains("two notes on lamp, 1 and 2"));
    }

    #[test]
    fn a_method_is_listed_by_its_whole_name() {
        let listing = "fn Factory::max_tokens(self, u64) -> Factory\nfn Factory::probe<S>(self) -> Factory\nfn Hand::lamp(self)\n";
        for (method, listed) in [
            ("max_tokens", true),
            ("probe", true),
            ("max", false),
            ("lamp", false),
        ] {
            assert_eq!(is_listed(method, listing), listed, "{method}");
        }
    }
}
