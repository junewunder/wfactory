use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::Serialize;
use serde_json::json;
use wf::Hand;
use wf::first_look::WorkTree;
use wf::report::checkout::folders_of;

use crate::checkout::{self, files_in, tree_around};
use crate::correction::{AppliesTo, front_matter, write_new};
use crate::document::words;
use crate::guide::FENCE;
use crate::names::{Noted, NotedInEach, noted_in};
use crate::private::ThisMachine;

const FOLDER: &str = "memory";
const INDEX: &str = "MEMORY.md";
const KIND: &str = "type";
const ABOUT_THE_PERSON: &str = "user";
const TITLE: &str = "name";
const BEGINS_A_NAME: &str = "note";
const GONE_PATHS_NOT_TOLD: &str = "History was not checked, since this clone does not have all of it: a note that names a path a commit moved or removed is listed under none of these. Get the rest with git fetch --unshallow";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Sort {
    CouldHaveACue,
    NamesAPathThatIsGone,
    AboutThePerson,
    NoneOfThese,
}

impl Sort {
    const ALL: [Sort; 4] = [
        Sort::CouldHaveACue,
        Sort::NamesAPathThatIsGone,
        Sort::AboutThePerson,
        Sort::NoneOfThese,
    ];

    fn of(note: &Note, noted: &Noted) -> Sort {
        if note.is_about_the_person {
            Sort::AboutThePerson
        } else if noted.could_have_a_cue() {
            Sort::CouldHaveACue
        } else if noted.names_a_path_that_is_gone {
            Sort::NamesAPathThatIsGone
        } else {
            Sort::NoneOfThese
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Sort::CouldHaveACue => {
                "Name a file or folder of this checkout or a command, so a guide could have a cue:"
            }
            Sort::NamesAPathThatIsGone => "Name a path that is gone:",
            Sort::AboutThePerson => "Marked as being about the person:",
            Sort::NoneOfThese => "None of these:",
        }
    }
}

struct Note {
    file: PathBuf,
    title: String,
    is_about_the_person: bool,
    body: String,
}

impl Note {
    fn read(file: PathBuf) -> anyhow::Result<Note> {
        let bytes =
            std::fs::read(&file).with_context(|| format!("cannot read {}", file.display()))?;
        let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
        Ok(Note::of(file, &text))
    }

    fn of(file: PathBuf, text: &str) -> Note {
        let (_, body) = instructions::split_front_matter(text);
        let front = &text[..text.len() - body.len()];
        let first_of = |key| instructions::values_at_any_depth(front, key).next();
        let heading = || {
            let heading = body.lines().find_map(|line| line.strip_prefix("# "))?;
            Some(heading.trim().to_owned())
        };
        let title = first_of(TITLE)
            .filter(|title| !title.is_empty())
            .or_else(heading)
            .unwrap_or_else(|| stem_of(&file));
        Note {
            title,
            is_about_the_person: first_of(KIND)
                .is_some_and(|kind| kind.eq_ignore_ascii_case(ABOUT_THE_PERSON)),
            body: body.trim().to_owned(),
            file,
        }
    }

    fn file_name(&self) -> String {
        let name = self.file.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    fn is_meant_by(&self, asked: &str) -> bool {
        Path::new(asked) == self.file || self.file_name() == asked || stem_of(&self.file) == asked
    }
}

fn stem_of(file: &Path) -> String {
    let stem = file.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}

struct Kept {
    looked_in: Vec<PathBuf>,
    main_checkout_not_recorded_in: Option<String>,
    notes: Vec<Note>,
}

impl Kept {
    fn about_this_checkout(hand: &Hand<'_>) -> anyhow::Result<Kept> {
        let projects = lane::default_projects_dir().with_context(|| {
            format!(
                "cannot tell where Claude Code keeps its notes, since neither {} nor HOME is set: set one",
                lane::CONFIG_DIR_VAR
            )
        })?;
        let found = folders_of(hand.root()?, Some(hand.state_dir()), &projects)?;
        let without_transcripts = found
            .worktrees_without_transcripts
            .iter()
            .map(|worktree| projects.join(lane::project_dir_name(Path::new(worktree))));
        let looked_in: Vec<PathBuf> = found
            .read
            .iter()
            .map(|read| PathBuf::from(&read.folder))
            .chain(without_transcripts)
            .map(|folder| folder.join(FOLDER))
            .collect();
        let mut notes = Vec::new();
        for folder in looked_in.iter().filter(|folder| folder.is_dir()) {
            for file in files_of_notes(folder)? {
                notes.push(Note::read(file)?);
            }
        }
        Ok(Kept {
            looked_in,
            main_checkout_not_recorded_in: found.main_checkout_not_recorded_in,
            notes,
        })
    }

    fn main_checkout_unread(&self) -> Option<String> {
        self.main_checkout_not_recorded_in.as_ref().map(|store| {
            format!(
                "The main checkout was not found and its notes are not read, because git does not record where it is in {store}: run guides from-notes in the main checkout to read them too"
            )
        })
    }

    fn and_what_is_unread(&self, said: String) -> String {
        std::iter::once(said)
            .chain(self.main_checkout_unread())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn where_it_looked(&self) -> String {
        let folders: Vec<String> = self
            .looked_in
            .iter()
            .map(|folder| format!("  {}", folder.display()))
            .collect();
        self.and_what_is_unread(format!(
            "Claude Code keeps no notes about this checkout here. Looked in:\n{}",
            folders.join("\n")
        ))
    }

    fn the_one_called(&self, asked: &str) -> anyhow::Result<&Note> {
        if self.notes.is_empty() {
            bail!("{}", self.where_it_looked());
        }
        let meant: Vec<&Note> = self
            .notes
            .iter()
            .filter(|note| note.is_meant_by(asked))
            .collect();
        match meant.as_slice() {
            [note] => Ok(note),
            [] => bail!(
                "{}",
                self.and_what_is_unread(format!(
                    "no note here is called {asked:?}: name one by its file, as guides from-notes lists it"
                ))
            ),
            several => {
                let files: Vec<String> = several
                    .iter()
                    .map(|note| format!("  {}", note.file.display()))
                    .collect();
                bail!(
                    "{} notes are called {asked:?}: name one by its whole path:\n{}",
                    several.len(),
                    files.join("\n")
                )
            }
        }
    }
}

fn files_of_notes(folder: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let cannot = || format!("cannot list the notes in {}", folder.display());
    let mut files = Vec::new();
    for entry in folder.read_dir().with_context(cannot)? {
        let file = entry.with_context(cannot)?.path();
        let is_a_note = file.extension().is_some_and(|it| it == "md")
            && file.file_name().is_some_and(|name| name != INDEX)
            && file.is_file();
        if is_a_note {
            files.push(file);
        }
    }
    files.sort_unstable();
    Ok(files)
}

fn what_they_name(tree: &WorkTree, notes: &[&Note]) -> anyhow::Result<NotedInEach> {
    let bodies: Vec<&str> = notes.iter().map(|note| note.body.as_str()).collect();
    noted_in(tree, &files_in(tree)?, &bodies)
}

pub fn list(hand: &Hand<'_>) -> anyhow::Result<()> {
    let kept = Kept::about_this_checkout(hand)?;
    let notes: Vec<&Note> = kept.notes.iter().collect();
    let NotedInEach {
        noted,
        history_is_whole,
    } = what_they_name(&tree_around(hand.root()?)?, &notes)?;
    let sorted: Vec<(Sort, &Note)> = notes
        .iter()
        .zip(&noted)
        .map(|(note, noted)| (Sort::of(note, noted), *note))
        .collect();
    let human = if sorted.is_empty() {
        kept.where_it_looked()
    } else {
        let mut lines = Vec::new();
        for sort in Sort::ALL {
            let mut of_it = sorted.iter().filter(|(of, _)| *of == sort).peekable();
            if of_it.peek().is_some() {
                lines.push(sort.heading().to_owned());
            }
            lines.extend(of_it.map(|(_, note)| format!("  {} ({})", note.title, note.file_name())));
        }
        let some_are_none_of_these = sorted.iter().any(|(sort, _)| *sort == Sort::NoneOfThese);
        if !history_is_whole && some_are_none_of_these {
            lines.push(GONE_PATHS_NOT_TOLD.to_owned());
        }
        kept.and_what_is_unread(lines.join("\n"))
    };
    let shown: Vec<_> = sorted
        .iter()
        .map(|(sort, note)| json!({ "title": note.title, "file": note.file, "sort": sort }))
        .collect();
    let mut json = json!({
        "notes": shown,
        "looked_in": kept.looked_in,
        "history_checked": history_is_whole,
    });
    if let Some(store) = &kept.main_checkout_not_recorded_in {
        json["main_checkout_not_recorded_in"] = json!(store);
    }
    hand.show(&human, &json)
}

pub fn draft(asked: &str, hand: &Hand<'_>) -> anyhow::Result<()> {
    let kept = Kept::about_this_checkout(hand)?;
    let note = kept.the_one_called(asked)?;
    let tree = tree_around(hand.root()?)?;
    let noted = what_they_name(&tree, &[note])?
        .noted
        .pop()
        .unwrap_or_default();
    let Draft { text, marked } = Draft::of(note, noted, &ThisMachine::read())?;
    let file = checkout::file_of(&name_from(&stem_of(&note.file)));
    write_new(tree.folder(), &file, &text)?;
    let mut lines = vec![format!(
        "Wrote {}, uncommitted, with the whole text of the note, {} words. Edit it until guides check passes.",
        file.display(),
        words(&note.body)
    )];
    if marked > 0 {
        let lines_are = if marked == 1 { "line is" } else { "lines are" };
        lines.push(format!(
            "{marked} {lines_are} marked as private to a person or this machine: guides check fails until the marks are gone."
        ));
    }
    hand.show(
        &lines.join("\n"),
        &json!({ "file": file, "marked_lines": marked }),
    )
}

struct Draft {
    text: String,
    marked: usize,
}

impl Draft {
    fn of(note: &Note, noted: Noted, here: &ThisMachine) -> anyhow::Result<Draft> {
        let paths: Vec<String> = noted.paths.into_iter().collect();
        let commands: Vec<String> = noted.commands.into_iter().collect();
        let to = AppliesTo {
            paths: &paths,
            commands: &commands,
            words: &[],
        };
        let front = front_matter(&to, None).map_err(anyhow::Error::msg)?;
        let mut marked = 0;
        let mut each_marked = |text: &str, comment: fn(&str) -> String| -> String {
            let lines: Vec<String> = text
                .lines()
                .map(|line| match here.marked(line, comment) {
                    Some(line) => {
                        marked += 1;
                        line
                    }
                    None => line.to_owned(),
                })
                .collect();
            lines.join("\n")
        };
        let front = each_marked(&front, |mark| format!("# {mark}"));
        let body = each_marked(&note.body, |mark| format!("<!-- {mark} -->"));
        Ok(Draft {
            text: format!("{FENCE}\n{front}\n{FENCE}\n\n{body}\n"),
            marked,
        })
    }
}

fn name_from(stem: &str) -> String {
    let stem = stem.to_lowercase();
    let parts = stem
        .split(|letter: char| !letter.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty());
    let begins_with_a_letter = parts
        .clone()
        .next()
        .is_some_and(|first| first.starts_with(|it: char| it.is_ascii_lowercase()));
    let before = (!begins_with_a_letter).then_some(BEGINS_A_NAME);
    before
        .into_iter()
        .chain(parts)
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guide::is_name;

    #[test]
    fn any_file_of_a_note_makes_a_name_a_guide_can_have() {
        for (stem, name) in [
            ("no_Greeting twice", "no-greeting-twice"),
            ("2026-plan", "note-2026-plan"),
            ("\u{e9}", "note"),
        ] {
            assert_eq!(name_from(stem), name);
            assert!(is_name(name), "{name}");
        }
    }

    #[test]
    fn a_title_is_the_notes_name_or_its_heading_or_its_file() {
        let titled = |text| Note::of(PathBuf::from("a_file.md"), text).title;
        assert_eq!(titled("---\nname: \"A: b\"\n---\n# C\n"), "A: b");
        assert_eq!(titled("Text.\n\n# C\n"), "C");
        assert_eq!(titled("Text."), "a_file");
    }
}
