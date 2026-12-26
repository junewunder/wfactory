mod checks;
mod links;
mod outside;
mod place;
mod since;
mod words;

use std::fmt;
use std::path::{Path, PathBuf};

use together::Note;
use wf::Hand;
use wf::first_look::WorkTree;

use crate::evidence::Evidence;
use crate::make::Text;
use crate::recap::{Commit, Recap, counted, minute};
use crate::work::{Changes, settled, trees};

use self::checks::Checks;
use self::outside::{Around, Outside, files_outside};
pub use self::place::quoted;
use self::place::{Elsewhere, Place, commits_elsewhere};
pub use self::words::{MOST_WORDS_OF_A_HAND_OVER, MOST_WORDS_OF_A_NOTE};
use self::words::{Piece, Room, count, few_of, items, within_the_limit};

const FROM_WHOEVER_HANDS_OVER: &str =
    "Note from whoever hands over, in their words and checked by nobody";

pub struct Source {
    pub recap: Recap,
    pub in_its_transcript: Option<Evidence>,
    pub note: Option<Note>,
}

pub struct HandOver<'a> {
    recap: &'a Recap,
    transcript_is_gone: bool,
    note: Option<String>,
    typed: Vec<Vec<Piece>>,
    typed_left_out: u64,
    elsewhere: Vec<Elsewhere>,
    places: Vec<Place>,
    folders_without_one: Vec<String>,
    commits: Vec<String>,
    checks: Checks,
    outside: Vec<Outside>,
    more: String,
    text: Text,
}

fn note_that_fits(note: Option<&str>) -> anyhow::Result<Option<&str>> {
    let note = note.map(str::trim).filter(|note| !note.is_empty());
    let words = note.map_or(0, count);
    anyhow::ensure!(
        words <= MOST_WORDS_OF_A_NOTE,
        "--note holds {words} words, and the text has room for {MOST_WORDS_OF_A_NOTE} of them: shorten it, or put the rest in a file of the repository and name that"
    );
    Ok(note)
}

fn in_order_of_work(
    evidence: &Evidence,
    changes: &Changes,
    first_folder: Option<&Path>,
) -> Vec<WorkTree> {
    let every = trees(evidence, changes);
    let first = first_folder.and_then(WorkTree::around);
    let mut ordered: Vec<WorkTree> = every
        .iter()
        .filter(|tree| {
            changes.last_below(tree.folder()).is_some()
                || first
                    .as_ref()
                    .is_none_or(|first| first.repository == tree.repository)
        })
        .cloned()
        .collect();
    if ordered.is_empty() {
        ordered = every;
    }
    ordered.sort_by_key(|tree| {
        let is_the_first = first.as_ref() == Some(tree);
        (
            std::cmp::Reverse(changes.last_below(tree.folder())),
            !is_the_first,
        )
    });
    ordered
}

fn commits_among(recap: &Recap, places: &[Place]) -> Vec<String> {
    let told = |commit: &Commit| match places.iter().any(|place| place.holds(&commit.id)) {
        true => commit.to_string(),
        false => format!("{commit} (not in what the checkout has now)"),
    };
    recap.commits.shown.iter().map(told).collect()
}

impl<'a> HandOver<'a> {
    pub fn of(
        source: &'a Source,
        note: Option<&str>,
        hand: &Hand<'_, ()>,
    ) -> anyhow::Result<HandOver<'a>> {
        let note = note_that_fits(note)?;
        let Source {
            recap,
            in_its_transcript,
            note: its_note,
        } = source;
        let its_note = its_note.as_ref();
        let transcript_is_gone = in_its_transcript.is_none();
        let from_the_recap = Evidence {
            folders: recap.folder.iter().map(PathBuf::from).collect(),
            ..Evidence::default()
        };
        let evidence = in_its_transcript.as_ref().unwrap_or(&from_the_recap);
        let changes = Changes::of(evidence, its_note);
        let folders: Vec<PathBuf> = evidence.folders.iter().map(|it| settled(it)).collect();
        let first_folder = folders.first().map(PathBuf::as_path);
        let trees = in_order_of_work(evidence, &changes, first_folder);
        let near = folders.iter().map(PathBuf::as_path);
        let near = near.filter(|folder| folder.is_dir());
        let text = Text::near(near.chain(trees.iter().map(WorkTree::folder)));
        let folder = first_folder.unwrap_or(Path::new("/"));
        let explained = |message: &str| {
            links::with_links_explained(&text.on_one_line(message), |link| {
                links::in_words(link, &recap.session, folder, &text, hand)
            })
        };
        let typed: Vec<Vec<Piece>> = match transcript_is_gone {
            true => {
                let kept = recap.typed.shown.iter();
                kept.map(|typed| explained(&typed.text)).collect()
            }
            false => {
                let typed = evidence.typed.iter();
                typed.map(|typed| explained(&typed.text)).collect()
            }
        };
        let app = lane::default_projects_dir();
        let of_the_app = app.as_deref().and_then(Path::parent).map(settled);
        let gone_or_without_git: Vec<PathBuf> = folders
            .iter()
            .filter(|folder| trees.is_empty() || !folder.is_dir())
            .cloned()
            .collect();
        let around = Around {
            trees: &trees,
            told_as_folders: &gone_or_without_git,
            of_the_harness: of_the_app
                .into_iter()
                .chain([settled(hand.state_dir())])
                .collect(),
            home: std::env::var_os("HOME").map(PathBuf::from),
        };
        let outside = files_outside(evidence, &around);
        let checks = match transcript_is_gone {
            true => Checks::from_the_recap(recap, first_folder, hand),
            false => Checks::now(evidence, &changes, &trees, first_folder, hand),
        };
        let places = trees
            .into_iter()
            .map(|tree| Place::of(tree, &changes, its_note))
            .collect::<anyhow::Result<Vec<Place>>>()?;
        let factory = wf::executable()?.to_string_lossy().into_owned();
        Ok(HandOver {
            note: note.map(|note| {
                let pieces = explained(note);
                let told: Vec<&str> = pieces.iter().map(|piece| piece.text.as_str()).collect();
                told.join(" ")
            }),
            typed_left_out: match transcript_is_gone {
                true => recap.typed.left_out,
                false => 0,
            },
            typed,
            folders_without_one: folders
                .iter()
                .filter(|folder| WorkTree::around(folder).is_none() || !folder.is_dir())
                .map(|folder| match folder.is_dir() {
                    true => format!(
                        "{} is in no git repository: its files exist only there",
                        folder.display()
                    ),
                    false => format!("{} is gone", folder.display()),
                })
                .collect(),
            commits: commits_among(recap, &places),
            elsewhere: commits_elsewhere(&recap.commits.shown, &places),
            places,
            checks,
            outside,
            more: place::quoted(&[&factory, "sessions", "show", &recap.session]),
            recap,
            transcript_is_gone,
            text,
        })
    }

    fn lines(&self, room: Room) -> Vec<String> {
        let mut lines = vec![format!(
            "Work handed over from the session {}. Files, git and checks were looked at {}, on the machine it ran on, where the paths below are.",
            self.recap.session,
            minute(self.checks.looked_at)
        )];
        if self.transcript_is_gone {
            lines.push(format!(
                "Its transcript is gone. What it was asked, did and left open comes from a recap written {}.",
                minute(self.recap.written_at)
            ));
        }
        if let Some(note) = &self.note {
            lines.push(format!("\n{FROM_WHOEVER_HANDS_OVER}:\n{note}"));
        }
        self.say_what_was_asked(&mut lines, room);
        self.say_where_it_is(&mut lines, room);
        self.say_what_was_done(&mut lines, room);
        lines.push(String::from("\nChecks"));
        lines.extend(self.checks.lines(room));
        self.say_what_is_open(&mut lines, room);
        self.say_what_is_outside(&mut lines, room);
        lines.push(format!("\nMore about the session: {}", self.more));
        lines
            .iter()
            .map(|line| self.text.without_secrets(line))
            .collect()
    }

    fn say_what_was_asked(&self, lines: &mut Vec<String>, room: Room) {
        let all = self.typed.len() as u64 + self.typed_left_out;
        if self.typed.is_empty() {
            lines.push(String::from(
                "\nAsked: no message typed by a person was seen",
            ));
            return;
        }
        lines.push(format!(
            "\nAsked, in the person's words ({}, oldest first)",
            counted(all, "message")
        ));
        let cut = self.typed.len().saturating_sub(room.messages);
        let left_out = cut as u64 + self.typed_left_out;
        for (nth, typed) in self.typed.iter().enumerate() {
            if nth == 0 || nth > cut {
                lines.push(format!("- {}", few_of(typed, room.words_of_a_message)));
            }
            if nth == 0 && left_out > 0 {
                let left_out = counted(left_out, "message");
                lines.push(format!("- ({left_out} between these not shown)"));
            }
        }
    }

    fn say_where_it_is(&self, lines: &mut Vec<String>, room: Room) {
        lines.push(String::from("\nWhere the work is"));
        for commit in self.elsewhere.iter().take(room.places) {
            lines.push(commit.line(room));
        }
        if self.elsewhere.len() > room.places {
            let more = (self.elsewhere.len() - room.places) as u64;
            lines.push(format!(
                "- and {} that the checkout does not have",
                counted(more, "more commit")
            ));
        }
        for place in self.places.iter().take(room.places) {
            lines.extend(place.lines(room));
        }
        for place in self.places.iter().skip(room.places).take(room.items) {
            lines.push(format!("- Also worked in: {}", place.tree.top));
        }
        let told = room.places + room.items;
        if self.places.len() > told {
            let more = counted((self.places.len() - told) as u64, "more checkout");
            lines.push(format!("- and in {more}"));
        }
        for folder in self.folders_without_one.iter().take(room.items) {
            lines.push(format!("- The folder {folder}"));
        }
        if self.places.is_empty() && self.folders_without_one.is_empty() {
            lines.push(String::from("- not known: the session names no folder"));
        }
    }

    fn say_what_was_done(&self, lines: &mut Vec<String>, room: Room) {
        lines.push(String::from("\nDone"));
        if self.commits.is_empty() {
            lines.push(String::from(match self.recap.some_commits_unread {
                true => "- Commits: not known",
                false => "- No commit was seen",
            }));
        } else {
            lines.push(String::from("- Commits, newest first"));
            items(lines, &self.commits, self.recap.commits.left_out, room);
        }
        let files = &self.recap.files;
        if files.shown.is_empty() {
            lines.push(String::from("- No changed file was seen"));
        } else {
            lines.push(String::from("- Changed files, committed or not"));
            items(lines, &files.shown, files.left_out, room);
        }
        if self.recap.more_files_may_have_changed {
            lines.push(String::from(
                "- Its commands may have changed more files than these",
            ));
        }
    }

    fn say_what_is_open(&self, lines: &mut Vec<String>, room: Room) {
        let open = &self.recap.open;
        lines.push(String::from("\nOpen"));
        let before = lines.len();
        if self.checks.to_run_again > 0 {
            let checks = counted(self.checks.to_run_again, "check");
            lines.push(format!(
                "- {checks} above did not pass on the files as they are now"
            ));
        }
        let left_running = &open.end_not_seen;
        if !left_running.shown.is_empty() {
            lines.push(String::from("- Started, and their end was not seen"));
            items(lines, &left_running.shown, left_running.left_out, room);
        }
        if let Some(at) = open.question_put_at {
            lines.push(format!(
                "- A question put to the person at {} has no answer",
                minute(at)
            ));
        }
        if lines.len() == before {
            lines.push(String::from(
                "- Nothing else was seen to be open. Whether all that was asked is done was not judged",
            ));
        }
    }

    fn say_what_is_outside(&self, lines: &mut Vec<String>, room: Room) {
        if self.transcript_is_gone {
            lines.push(String::from(
                "\nFiles outside the repository: not known without the transcript",
            ));
        } else if !self.outside.is_empty() {
            lines.push(String::from(
                "\nWarning: these files are outside the repository, in no commit, and may go away. Copy what the work needs",
            ));
            items(lines, &self.outside, 0, room);
        }
    }
}

impl fmt::Display for HandOver<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&within_the_limit(|room| self.lines(room)))
    }
}
