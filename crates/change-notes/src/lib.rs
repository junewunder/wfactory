pub mod calls;

use std::path::Path;

use anyhow::{Context, bail};

pub const DIRECTORY: &str = "crates/wf/changes";
pub const CHANGED: &str = "What changed:";
pub const TO_DO: &str = "What to do:";

const EXTENSION: &str = ".txt";
const DIGITS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note<'a> {
    pub number: u32,
    pub changed: &'a str,
    pub to_do: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub text: String,
}

pub fn file_name(number: u32, about: &str) -> String {
    format!("{number:0DIGITS$}-{about}{EXTENSION}")
}

pub fn number_in(file_name: &str) -> Option<u32> {
    number_and_subject(file_name).map(|(number, _)| number)
}

fn number_and_subject(file_name: &str) -> Option<(u32, &str)> {
    let (digits, about) = file_name.strip_suffix(EXTENSION)?.split_once('-')?;
    let named = digits.len() >= DIGITS
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && !about.is_empty();
    named.then(|| Some((digits.parse().ok()?, about))).flatten()
}

pub fn files_in(directory: &Path) -> anyhow::Result<Vec<File>> {
    let mut files = Vec::new();
    let entries = std::fs::read_dir(directory)
        .with_context(|| format!("cannot read {}", directory.display()))?;
    for entry in entries {
        let path = entry?.path();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        files.push(File { name, text });
    }
    files.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(files)
}

pub fn read(files: &[File]) -> anyhow::Result<Vec<Note<'_>>> {
    let mut numbered = files
        .iter()
        .map(|file| Ok((note(file)?, file.name.as_str())))
        .collect::<anyhow::Result<Vec<_>>>()?;
    numbered.sort_by_key(|(note, _)| note.number);
    for pair in numbered.windows(2) {
        if let [(first, one), (second, other)] = pair
            && first.number == second.number
        {
            bail!(
                "{DIRECTORY}/{one} and {DIRECTORY}/{other} are both note {}: keep the number of the one that landed first and rename the other to the number after the latest",
                first.number
            );
        }
    }
    for (expected, (note, name)) in (1..).zip(&numbered) {
        if note.number != expected {
            bail!(
                "{DIRECTORY} has no note {expected}, and {name} comes after it: restore note {expected} if it was removed, or rename {name}, since notes are numbered from 1 with none left out"
            );
        }
    }
    Ok(numbered.into_iter().map(|(note, _)| note).collect())
}

fn note(file: &File) -> anyhow::Result<Note<'_>> {
    let name = &file.name;
    let number = number_in(name).with_context(|| {
        format!(
            "{DIRECTORY}/{name} is not named as a note: name it by its number and what changed, such as {}",
            file_name(1, "conflict-rounds")
        )
    })?;
    let parts = file
        .text
        .trim()
        .strip_prefix(CHANGED)
        .and_then(|text| text.split_once(&format!("\n{TO_DO}")))
        .map(|(changed, to_do)| (changed.trim(), to_do.trim()))
        .filter(|(changed, to_do)| !changed.is_empty() && !to_do.is_empty());
    let Some((changed, to_do)) = parts else {
        bail!(
            "{DIRECTORY}/{name} must say both things a factory's author asks: start it with \"{CHANGED}\" and what changed, then a line that starts with \"{TO_DO}\" and what to do"
        );
    };
    Ok(Note {
        number,
        changed,
        to_do,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> File {
        File {
            name: name.to_owned(),
            text: format!("{CHANGED} the lamp of {name}\nis green.\n\n{TO_DO} nothing.\n"),
        }
    }

    fn refusal(files: &[File]) -> String {
        read(files).unwrap_err().to_string()
    }

    #[test]
    fn notes_are_read_in_the_order_of_their_numbers() {
        let files = ["0002-b.txt", "10000-d.txt", "0001-a.txt"].map(file);
        let first_two = [files[0].clone(), files[2].clone()];
        let notes = read(&first_two).unwrap();
        assert_eq!(
            notes,
            [
                Note {
                    number: 1,
                    changed: "the lamp of 0001-a.txt\nis green.",
                    to_do: "nothing."
                },
                Note {
                    number: 2,
                    changed: "the lamp of 0002-b.txt\nis green.",
                    to_do: "nothing."
                },
            ]
        );
        assert_eq!(number_in(&files[1].name), Some(10_000));
        assert_eq!(read(&[]).unwrap(), []);
    }

    #[test]
    fn a_repeated_number_is_refused_and_both_files_are_named() {
        let said = refusal(&["0001-a.txt", "0002-b.txt", "0002-c.txt"].map(file));
        assert!(
            said.contains("0002-b.txt and crates/wf/changes/0002-c.txt are both note 2"),
            "{said}"
        );
    }

    #[test]
    fn a_missing_number_is_refused_and_named() {
        for (files, missing) in [
            (["0001-a.txt", "0003-c.txt"], "has no note 2, and 0003-c"),
            (["0002-b.txt", "0003-c.txt"], "has no note 1, and 0002-b"),
        ] {
            let said = refusal(&files.map(file));
            assert!(said.contains(missing), "{said}");
        }
    }

    #[test]
    fn a_file_with_another_name_is_refused() {
        for name in [
            "lamp.txt",
            "1-lamp.txt",
            "0001-.txt",
            "0001-lamp.md",
            "0001",
        ] {
            let said = refusal(&[file(name)]);
            assert!(said.contains("0001-conflict-rounds.txt"), "{said}");
        }
    }

    #[test]
    fn a_note_that_leaves_out_what_changed_or_what_to_do_is_refused() {
        for text in [
            "",
            "The lamp is green.",
            "What changed: the lamp is green.",
            "What changed: the lamp is green.\nWhat to do:\n",
            "What changed:\nWhat to do: look.",
            "What to do: look.\nWhat changed: the lamp.",
        ] {
            let said = refusal(&[File {
                name: String::from("0001-lamp.txt"),
                text: text.to_owned(),
            }]);
            assert!(said.contains(TO_DO), "{text:?}: {said}");
        }
    }

    #[test]
    fn a_directory_is_read_without_its_hidden_files() {
        let directory = tempfile::tempdir().unwrap();
        for name in ["0002-b.txt", ".0001-a.txt.swp", "0001-a.txt"] {
            std::fs::write(directory.path().join(name), file(name).text).unwrap();
        }
        assert_eq!(
            files_in(directory.path()).unwrap(),
            ["0001-a.txt", "0002-b.txt"].map(file)
        );
    }
}
