use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use wf::Hand;
use wf::first_look::WorkTree;

use crate::evidence::{CheckRun, Evidence, RanIn, Verdict};
use crate::make::{is_cut, last_runs};
use crate::recap::{Recap, counted, minute};
use crate::work::Changes;

use super::since::{FilesNow, Since};
use super::words::{Room, count, few, whole};

const MOST_FILES_NAMED: usize = 3;
const BEFORE_A_TARGET: &str = " on `";
const AFTER_A_TARGET: &str = "` alone";
const OF_A_JOB: &str = "job ";
const RUN_IT_AGAIN: &str = "Run it again";

enum OnTheseFiles {
    AsTheyAre,
    WrittenWhileItRan(Vec<PathBuf>),
    WrittenSince(Vec<PathBuf>),
    PerhapsRemovedSince(Vec<String>),
    PerhapsRemovedWhileItRan(Vec<String>),
    NotKnown,
    NotKnownWithoutTheTranscript,
}

enum Command {
    IsItsName,
    Known(String),
    NotKnown,
    CutInTheRecap,
}

struct Line {
    name: String,
    command: Command,
    ran_in: String,
    verdict: Verdict,
    at: Option<Timestamp>,
    on: OnTheseFiles,
}

pub struct Checks {
    pub looked_at: Timestamp,
    pub to_run_again: u64,
    lines: Vec<Line>,
    never_ran: Vec<NeverRan>,
}

struct NeverRan {
    name: String,
    command: String,
}

struct Trees<'a> {
    changes: &'a Changes,
    main: Option<PathBuf>,
    looked: BTreeMap<PathBuf, Option<FilesNow>>,
}

impl Trees<'_> {
    fn at(&mut self, folder: &Path) -> Option<&FilesNow> {
        let tree = folder.is_dir().then(|| WorkTree::around(folder))??;
        self.looked
            .entry(tree.folder().to_path_buf())
            .or_insert_with(|| {
                FilesNow::of(tree, self.changes)
                    .inspect_err(|error| {
                        tracing::warn!(name: "recap.files_unread", error = format!("{error:#}"), "recap.files_unread");
                    })
                    .ok()
            })
            .as_ref()
    }

    fn since(&mut self, run: &CheckRun) -> OnTheseFiles {
        let (RanIn::Folder(folder), Some(began), Some(ended)) = (&run.ran_in, run.began, run.ended)
        else {
            return OnTheseFiles::NotKnown;
        };
        let Some(files) = self.at(folder) else {
            return OnTheseFiles::NotKnown;
        };
        let (Ok(since), Ok(during)) = (files.after(ended.earliest.max(began)), files.after(began))
        else {
            return OnTheseFiles::NotKnown;
        };
        if !since.written.is_empty() {
            OnTheseFiles::WrittenSince(since.written)
        } else if !during.written.is_empty() {
            OnTheseFiles::WrittenWhileItRan(during.written)
        } else if !since.signs_of_a_removal.is_empty() {
            OnTheseFiles::PerhapsRemovedSince(since.signs_of_a_removal)
        } else if during != Since::default() {
            OnTheseFiles::PerhapsRemovedWhileItRan(during.signs_of_a_removal)
        } else {
            OnTheseFiles::AsTheyAre
        }
    }

    fn named(&self, ran_in: &RanIn) -> String {
        match ran_in {
            RanIn::Folder(folder) => {
                let below = self
                    .main
                    .as_ref()
                    .and_then(|main| folder.strip_prefix(main).ok());
                match below {
                    Some(below) if below.as_os_str().is_empty() => String::new(),
                    Some(below) => format!(" (in the folder {})", below.display()),
                    None => format!(" (in {})", folder.display()),
                }
            }
            RanIn::TheSessionsFolder | RanIn::NotKnown { .. } => {
                String::from(" (in a folder not known)")
            }
        }
    }
}

fn command_of(run: &CheckRun, hand: &Hand<'_, ()>) -> Command {
    if run.call.is_some() {
        return Command::IsItsName;
    }
    let folder = match &run.ran_in {
        RanIn::Folder(folder) => Some(folder.as_path()),
        RanIn::TheSessionsFolder | RanIn::NotKnown { .. } => None,
    };
    command_named(&run.name, folder, hand).map_or(Command::NotKnown, Command::Known)
}

fn command_named(name: &str, folder: Option<&Path>, hand: &Hand<'_, ()>) -> Option<String> {
    if let Some(job) = name.strip_prefix(OF_A_JOB) {
        return hand.operator_jobs().iter().find_map(|known| {
            let target = job.strip_prefix(known.name.as_str())?;
            let is_it = target.is_empty() || target.starts_with(' ');
            is_it.then(|| format!("{}{target}", lane::shell_join(&known.command)))
        });
    }
    let (name, target) = match name.split_once(BEFORE_A_TARGET) {
        Some((name, target)) => (name, Some(target.strip_suffix(AFTER_A_TARGET)?)),
        None => (name, None),
    };
    let check = hand
        .operator_checks()
        .iter()
        .find(|check| check.is_asked_for_by(name))?;
    let mut command = check.run.command.clone();
    if let Some(target) = target {
        command.extend((check.target()?.args)(folder?, target).ok()?);
    }
    Some(lane::shell_join(&command))
}

fn named_files(files: &[PathBuf], room: Room) -> String {
    let files: Vec<String> = files
        .iter()
        .map(|file| file.to_string_lossy().into_owned())
        .collect();
    first_of(&files, room)
}

fn first_of(all: &[String], room: Room) -> String {
    let named: Vec<String> = all
        .iter()
        .take(MOST_FILES_NAMED)
        .map(|one| few(one, room.words_of_an_item))
        .collect();
    let more = match all.len().saturating_sub(MOST_FILES_NAMED) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    format!("{}{more}", named.join(", "))
}

fn most_words_of_a_command(room: Room) -> usize {
    room.words_of_a_message * 2
}

fn its_command(command: &str, room: Room) -> String {
    match whole(command, most_words_of_a_command(room)) {
        Some(command) => format!("Its command: {command}"),
        None => format!(
            "Its command, of {}, is too long to show here",
            counted(count(command) as u64, "word")
        ),
    }
}

fn ended_with(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Passed => "passed",
        Verdict::Failed => "failed",
        Verdict::NotKnown => "ended, and its verdict is not known",
        Verdict::EndNotSeen => "started, and its end was not seen",
    }
}

impl Line {
    fn passed_on_these_files(&self) -> bool {
        self.verdict == Verdict::Passed && matches!(self.on, OnTheseFiles::AsTheyAre)
    }

    fn told_name(&self, room: Room) -> String {
        if matches!(self.command, Command::CutInTheRecap) {
            return String::from("A check whose command is too long for the recap to hold");
        }
        if let Some(name) = whole(&self.name, most_words_of_a_command(room)) {
            return name.to_owned();
        }
        if matches!(self.command, Command::IsItsName) {
            let words = counted(count(&self.name) as u64, "word");
            return format!("A check whose command, of {words}, is too long to show here");
        }
        let without_its_target = match self.name.strip_prefix(OF_A_JOB) {
            Some(job) => {
                let job = job.split(' ').next().unwrap_or_default();
                format!("{OF_A_JOB}{job}")
            }
            None => {
                let name = self.name.split(BEFORE_A_TARGET).next();
                few(name.unwrap_or_default(), room.words_of_an_item)
            }
        };
        format!("{without_its_target}, on a target too long to show here")
    }

    fn stands(&self, room: Room) -> String {
        let how = ended_with(self.verdict);
        if !matches!(self.verdict, Verdict::Passed | Verdict::Failed) {
            return how.to_owned();
        }
        match &self.on {
            OnTheseFiles::AsTheyAre => format!("{how} on the files as they are now"),
            OnTheseFiles::WrittenSince(files) => format!(
                "{how}, but not on the files as they are now: {} written since ({}). {RUN_IT_AGAIN}",
                counted_as_written(files),
                named_files(files, room)
            ),
            OnTheseFiles::WrittenWhileItRan(files) => format!(
                "{how}, but {} written while its command ran ({}), so it may not hold for the files as they are now. {RUN_IT_AGAIN}",
                counted_as_written(files),
                named_files(files, room)
            ),
            OnTheseFiles::PerhapsRemovedSince(signs) => format!(
                "{how}, but a file may have been removed since ({}). {RUN_IT_AGAIN}",
                first_of(signs, room)
            ),
            OnTheseFiles::PerhapsRemovedWhileItRan(signs) => format!(
                "{how}, but a file may have been removed while its command ran ({}). {RUN_IT_AGAIN}",
                first_of(signs, room)
            ),
            OnTheseFiles::NotKnown => {
                format!("{how}, and whether files changed since is not known. {RUN_IT_AGAIN}")
            }
            OnTheseFiles::NotKnownWithoutTheTranscript => format!(
                "{how} by then, and whether that holds for the files as they are now is not known. {RUN_IT_AGAIN}"
            ),
        }
    }

    fn in_words(&self, room: Room) -> String {
        let mut told = format!(
            "{}{}: {}",
            self.told_name(room),
            self.ran_in,
            self.stands(room)
        );
        if let Some(at) = self.at {
            told.push_str(&format!(". It ended {}", minute(at)));
        }
        match &self.command {
            Command::Known(command) => {
                told.push_str(&format!(". {}", its_command(command, room)));
            }
            Command::NotKnown => told.push_str(". Its command is not known here"),
            Command::IsItsName | Command::CutInTheRecap => {}
        }
        told
    }
}

fn counted_as_written(files: &[PathBuf]) -> String {
    let count = files.len() as u64;
    let were = if count == 1 { "was" } else { "were" };
    format!("{} {were}", counted(count, "file"))
}

fn never_ran(lines: &[Line], hand: &Hand<'_, ()>) -> Vec<NeverRan> {
    let ran = |name: &String, command: &String| {
        lines.iter().any(|line| {
            let its = match &line.command {
                Command::Known(its) => Some(its),
                _ => None,
            };
            [Some(&line.name), its]
                .into_iter()
                .flatten()
                .any(|known| known == name || known == command)
        })
    };
    hand.operator_checks()
        .iter()
        .map(|check| NeverRan {
            name: check.name_to_ask_for(),
            command: lane::shell_join(&check.run.command),
        })
        .filter(|check| !ran(&check.name, &check.command))
        .collect()
}

impl NeverRan {
    fn in_words(&self, room: Room) -> String {
        format!(
            "{}: no run by the session was seen. {}",
            self.name,
            its_command(&self.command, room)
        )
    }
}

impl Checks {
    pub fn now(
        evidence: &Evidence,
        changes: &Changes,
        trees: &[WorkTree],
        first_folder: Option<&Path>,
        hand: &Hand<'_, ()>,
    ) -> Checks {
        let mut looked = Trees {
            changes,
            main: trees.first().map(|tree| tree.folder().to_path_buf()),
            looked: BTreeMap::new(),
        };
        let lines: Vec<Line> = last_runs(evidence, first_folder)
            .into_iter()
            .map(|(run, _)| Line {
                command: command_of(&run, hand),
                ran_in: looked.named(&run.ran_in),
                on: looked.since(&run),
                verdict: run.verdict,
                at: run.ended.map(|ended| ended.latest),
                name: run.name,
            })
            .collect();
        Checks::told_in(lines, 0, hand)
    }

    pub fn from_the_recap(recap: &Recap, folder: Option<&Path>, hand: &Hand<'_, ()>) -> Checks {
        let checks = recap.checks.shown.iter();
        let lines = checks
            .map(|check| Line {
                command: match is_cut(&check.name) {
                    true => Command::CutInTheRecap,
                    false => command_named(&check.name, folder, hand)
                        .map_or(Command::IsItsName, Command::Known),
                },
                ran_in: String::new(),
                on: OnTheseFiles::NotKnownWithoutTheTranscript,
                verdict: check.verdict,
                at: None,
                name: check.name.clone(),
            })
            .collect();
        Checks::told_in(lines, recap.checks.left_out, hand)
    }

    fn told_in(lines: Vec<Line>, left_out: u64, hand: &Hand<'_, ()>) -> Checks {
        let to_run_again = lines.iter().filter(|it| !it.passed_on_these_files());
        Checks {
            looked_at: hand.now(),
            to_run_again: to_run_again.count() as u64 + left_out,
            never_ran: never_ran(&lines, hand),
            lines,
        }
    }

    pub fn lines(&self, room: Room) -> Vec<String> {
        if self.lines.is_empty() && self.never_ran.is_empty() {
            return vec![String::from("- No run of a known check was seen")];
        }
        let ran = self.lines.iter().map(|line| line.in_words(room));
        let all = ran.chain(self.never_ran.iter().map(|check| check.in_words(room)));
        let mut lines: Vec<String> = all
            .take(room.items)
            .map(|line| format!("- {line}"))
            .collect();
        let count = self.lines.len() + self.never_ran.len();
        if count > room.items {
            lines.push(format!("- and {} more", count - room.items));
        }
        lines
    }
}
