use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use wf::Hand;
use wf::first_look::WorkTree;

use crate::evidence::{CheckRun, Evidence, RanIn, Verdict};
use crate::make::last_runs;
use crate::recap::{Recap, counted, minute};

use super::since::FilesNow;
use super::words::{Room, few};

const MOST_FILES_NAMED: usize = 3;
const BEFORE_A_TARGET: &str = " on `";
const AFTER_A_TARGET: &str = "` alone";
const OF_A_JOB: &str = "job ";

enum OnTheseFiles {
    AsTheyAre,
    WrittenWhileItRan(Vec<PathBuf>),
    WrittenSince(Vec<PathBuf>),
    NotKnown,
}

struct Line {
    name: String,
    command: Option<String>,
    ran_in: String,
    verdict: Verdict,
    at: Option<Timestamp>,
    on: OnTheseFiles,
}

pub struct Checks {
    pub looked_at: Timestamp,
    pub to_run_again: u64,
    lines: Vec<String>,
    never_ran: Vec<String>,
}

struct Trees {
    main: Option<PathBuf>,
    looked: BTreeMap<PathBuf, Option<FilesNow>>,
}

impl Trees {
    fn at(&mut self, folder: &Path) -> Option<&FilesNow> {
        let tree = folder.is_dir().then(|| WorkTree::around(folder))??;
        self.looked
            .entry(tree.folder().to_path_buf())
            .or_insert_with(|| {
                FilesNow::of(tree)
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
        match (
            files.written_after(ended.earliest.max(began)),
            files.written_after(began),
        ) {
            (Ok(since), _) if !since.is_empty() => OnTheseFiles::WrittenSince(since),
            (Ok(_), Ok(during)) if !during.is_empty() => OnTheseFiles::WrittenWhileItRan(during),
            (Ok(_), Ok(_)) => OnTheseFiles::AsTheyAre,
            _ => OnTheseFiles::NotKnown,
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

fn command_of(run: &CheckRun, hand: &Hand<'_, ()>) -> Option<String> {
    if run.call.is_some() {
        return Some(run.name.clone());
    }
    if let Some(job) = run.name.strip_prefix(OF_A_JOB) {
        return hand.owner_jobs().iter().find_map(|known| {
            let target = job.strip_prefix(known.name.as_str())?;
            let is_it = target.is_empty() || target.starts_with(' ');
            is_it.then(|| format!("{}{target}", lane::shell_join(&known.command)))
        });
    }
    let (name, target) = match run.name.split_once(BEFORE_A_TARGET) {
        Some((name, target)) => (name, Some(target.strip_suffix(AFTER_A_TARGET)?)),
        None => (run.name.as_str(), None),
    };
    let check = hand
        .owner_checks()
        .iter()
        .find(|check| check.is_asked_for_by(name))?;
    let mut command = check.run.command.clone();
    if let Some(target) = target {
        let RanIn::Folder(folder) = &run.ran_in else {
            return None;
        };
        command.extend((check.target()?.args)(folder, target).ok()?);
    }
    Some(lane::shell_join(&command))
}

fn named_files(files: &[PathBuf]) -> String {
    let named: Vec<String> = files
        .iter()
        .take(MOST_FILES_NAMED)
        .map(|file| file.to_string_lossy().into_owned())
        .collect();
    let more = match files.len().saturating_sub(MOST_FILES_NAMED) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    format!("{}{more}", named.join(", "))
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

    fn in_words(&self) -> String {
        let how = ended_with(self.verdict);
        let has_a_verdict = matches!(self.verdict, Verdict::Passed | Verdict::Failed);
        let stands = match &self.on {
            _ if !has_a_verdict => how.to_owned(),
            OnTheseFiles::AsTheyAre => format!("{how} on the files as they are now"),
            OnTheseFiles::WrittenSince(files) => format!(
                "{how}, but not on the files as they are now: {} written since ({}). Run it again",
                counted_as_written(files),
                named_files(files)
            ),
            OnTheseFiles::WrittenWhileItRan(files) => format!(
                "{how}, but {} written while its command ran ({}), so it may not hold for the files as they are now. Run it again",
                counted_as_written(files),
                named_files(files)
            ),
            OnTheseFiles::NotKnown => {
                format!("{how}, and whether files changed since is not known. Run it again")
            }
        };
        let command = match &self.command {
            Some(command) if *command == self.name => String::new(),
            Some(command) => format!(". Its command: {command}"),
            None => String::from(". Its command is not known here"),
        };
        let at = self
            .at
            .map_or_else(String::new, |at| format!(", {}", minute(at)));
        format!("{}{}: {stands}{command}{at}", self.name, self.ran_in)
    }
}

fn counted_as_written(files: &[PathBuf]) -> String {
    let count = files.len() as u64;
    let were = if count == 1 { "was" } else { "were" };
    format!("{} {were}", counted(count, "file"))
}

fn never_ran(ran: &[String], hand: &Hand<'_, ()>) -> Vec<String> {
    hand.owner_checks()
        .iter()
        .map(|check| {
            (
                check.name_to_ask_for(),
                lane::shell_join(&check.run.command),
            )
        })
        .filter(|(name, command)| !ran.contains(command) && !ran.contains(name))
        .map(|(name, command)| {
            format!("{name}: no run by the session was seen. Its command: {command}")
        })
        .collect()
}

impl Checks {
    pub fn now(
        evidence: &Evidence,
        trees: &[WorkTree],
        first_folder: Option<&Path>,
        hand: &Hand<'_, ()>,
    ) -> Checks {
        let mut looked = Trees {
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
        let ran: Vec<String> = lines
            .iter()
            .flat_map(|line| [Some(line.name.clone()), line.command.clone()])
            .flatten()
            .collect();
        Checks {
            looked_at: hand.now(),
            to_run_again: lines
                .iter()
                .filter(|it| !it.passed_on_these_files())
                .count() as u64,
            lines: lines.iter().map(Line::in_words).collect(),
            never_ran: never_ran(&ran, hand),
        }
    }

    pub fn from_the_recap(recap: &Recap, hand: &Hand<'_, ()>) -> Checks {
        let checks = &recap.checks.shown;
        let ran: Vec<String> = checks.iter().map(|check| check.name.clone()).collect();
        Checks {
            looked_at: hand.now(),
            to_run_again: checks.len() as u64 + recap.checks.left_out,
            lines: checks
                .iter()
                .map(|check| {
                    let how = ended_with(check.verdict);
                    let name = &check.name;
                    format!("{name}: {how} by then, and whether that holds for the files as they are now is not known. Run it again")
                })
                .collect(),
            never_ran: never_ran(&ran, hand),
        }
    }

    pub fn lines(&self, room: Room) -> Vec<String> {
        if self.lines.is_empty() && self.never_ran.is_empty() {
            return vec![String::from("- No run of a known check was seen")];
        }
        let all: Vec<&String> = self.lines.iter().chain(&self.never_ran).collect();
        let shown = all.iter().take(room.items);
        let mut lines: Vec<String> = shown
            .map(|line| format!("- {}", few(line, room.words_of_a_message * 2)))
            .collect();
        if all.len() > room.items {
            lines.push(format!("- and {} more", all.len() - room.items));
        }
        lines
    }
}
