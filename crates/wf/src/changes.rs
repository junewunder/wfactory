use change_notes::{CHANGED, Note, TO_DO};
use serde::{Deserialize, Serialize};

use crate::output::Render;

const NOTES: &[Note<'static>] = include!(concat!(env!("OUT_DIR"), "/change_notes.rs"));

pub fn latest() -> u32 {
    NOTES.last().map_or(0, |note| note.number)
}

pub fn all_after(number: u32) -> Vec<Change> {
    Change::all_after(NOTES, number)
}

pub fn after(number: u32) -> Changes {
    Changes::of(NOTES, number)
}

#[derive(Debug, Serialize)]
pub struct Changes {
    after: u32,
    latest: u32,
    notes: Vec<Change>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Change {
    number: u32,
    changed: String,
    to_do: String,
}

impl Change {
    pub fn all_after(notes: &[Note<'_>], after: u32) -> Vec<Change> {
        notes
            .iter()
            .filter(|note| note.number > after)
            .map(|note| Change {
                number: note.number,
                changed: note.changed.to_owned(),
                to_do: note.to_do.to_owned(),
            })
            .collect()
    }

    pub fn all_in_words(changes: &[Change]) -> String {
        changes
            .iter()
            .map(|change| {
                format!(
                    "Change note {}\n{CHANGED} {}\n{TO_DO} {}\n",
                    change.number, change.changed, change.to_do
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Changes {
    fn of(notes: &[Note<'static>], after: u32) -> Changes {
        Changes {
            after,
            latest: notes.last().map_or(0, |note| note.number),
            notes: Change::all_after(notes, after),
        }
    }
}

impl Render for Changes {
    fn human(&self) -> String {
        if self.notes.is_empty() {
            return format!(
                "No change notes after {}: the latest in this wf build is {}.",
                self.after, self.latest
            );
        }
        Change::all_in_words(&self.notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREE: [Note<'static>; 3] = [
        Note {
            number: 1,
            changed: "a lamp",
            to_do: "light it",
        },
        Note {
            number: 2,
            changed: "a desk",
            to_do: "sit",
        },
        Note {
            number: 3,
            changed: "a door",
            to_do: "knock",
        },
    ];

    #[test]
    fn exactly_the_notes_after_the_number_are_printed_oldest_first() {
        assert_eq!(
            Changes::of(&THREE, 1).human(),
            "Change note 2\nWhat changed: a desk\nWhat to do: sit\n\nChange note 3\nWhat changed: a door\nWhat to do: knock\n"
        );
        let numbers = |after| -> Vec<u32> {
            let changes = Changes::of(&THREE, after);
            changes.notes.iter().map(|note| note.number).collect()
        };
        assert_eq!(numbers(0), [1, 2, 3]);
        assert_eq!(numbers(2), [3]);
    }

    #[test]
    fn it_says_so_when_no_note_comes_after_the_number() {
        for after in [3, 9] {
            assert_eq!(
                Changes::of(&THREE, after).human(),
                format!("No change notes after {after}: the latest in this wf build is 3.")
            );
        }
        assert!(
            Changes::of(&[], 0)
                .human()
                .contains("latest in this wf build is 0")
        );
    }
}
