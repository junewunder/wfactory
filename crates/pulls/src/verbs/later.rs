use anyhow::{bail, ensure};
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wf::Checkout;

use crate::branch::{NUMBER, pull_request_meant};
use crate::held::held;
use crate::left::{LOCK_FILE, LeftNotes, Note, Noted, noted, write};
use crate::machine_paths::MachinePaths;
use crate::opened::{closed_by, refuse_what_wf_alone_may_write};
use crate::verb::{Chosen, Said, Verb};
use crate::verbs::{number_property, title_property};

pub const TITLE: &str =
    "For later: what is left to do, in the words an issue's title would have. It adds a note";
const REASON: &str = "With a title: why it is left, and what whoever takes it up must know";
const PLACE: &str = "With a title: where in the code it is, as a path from the top of the repository, with a line if one helps";
const ANOTHER: &str =
    "With a title: add it although a note that may say the same stands there already";
const REMOVE: &str = "The name of a note to take out, as later lists it, once it is dealt with";
const LONGEST_TITLE: usize = 200;

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Later {
    #[arg(value_name = "NUMBER", help = NUMBER, value_parser = clap::value_parser!(u64).range(1..))]
    #[serde(default)]
    number: Option<u64>,
    #[arg(long, value_name = "TITLE", help = TITLE, requires_all = ["reason", "place"])]
    #[serde(default)]
    title: Option<String>,
    #[arg(long, value_name = "TEXT", help = REASON, requires = "title")]
    #[serde(default)]
    reason: Option<String>,
    #[arg(long, value_name = "PATH", help = PLACE, requires = "title")]
    #[serde(default)]
    place: Option<String>,
    #[arg(long, help = ANOTHER, requires = "title")]
    #[serde(default)]
    another: bool,
    #[arg(long, value_name = "NAME", help = REMOVE, conflicts_with = "title")]
    #[serde(default)]
    remove: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteDid {
    Added,
    StoodThere,
    TakenOut,
    Listed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Left {
    pub number: u64,
    pub url: String,
    pub did: NoteDid,
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteAsk {
    Add { note: Note, another: bool },
    Remove(String),
    List,
}

impl Verb for Later {
    const NAME: &'static str = "later";
    const ABOUT: &'static str = "Keep what your open pull request leaves for later as notes in its description, where a reviewer sees them: add one, take out one that is dealt with, or with neither list them. After the merge, done files each as an issue once or shows it, as the factory chose (pulls::LeftNotes). Use this in place of filing an issue before the merge";

    fn properties() -> Value {
        json!({
            "number": number_property(),
            "title": title_property(),
            "reason": {"type": "string", "description": REASON},
            "place": {"type": "string", "description": PLACE},
            "another": {"type": "boolean", "description": ANOTHER},
            "remove": {"type": "string", "description": REMOVE},
        })
    }

    fn answer(&self, checkout: &Checkout<'_>, chosen: &Chosen) -> anyhow::Result<Said> {
        if std::env::var_os(lane::WF_UNIT).is_some() {
            bail!(
                "this session works a unit, whose pull request wf describes itself: say in the report you submit what the change leaves for later"
            );
        }
        let left = later(checkout, self.number, self.asked()?)?;
        Ok(Said {
            answer: left.human(chosen.left_notes).into(),
            json: serde_json::to_value(&left)?,
            exit: 0,
        })
    }
}

impl Later {
    fn asked(&self) -> anyhow::Result<NoteAsk> {
        let given = |text: &Option<String>| text.clone().unwrap_or_default();
        match (&self.title, &self.remove) {
            (Some(_), Some(_)) => bail!("give either a title or remove, not both"),
            (None, _) if self.reason.is_some() || self.place.is_some() || self.another => {
                bail!("reason, place and another go with a title")
            }
            (None, Some(name)) => Ok(NoteAsk::Remove(name.trim().to_owned())),
            (None, None) => Ok(NoteAsk::List),
            (Some(title), None) => Ok(NoteAsk::Add {
                note: Note::new(title, &given(&self.reason), &given(&self.place)),
                another: self.another,
            }),
        }
    }
}

pub fn later(checkout: &Checkout<'_>, number: Option<u64>, asked: NoteAsk) -> anyhow::Result<Left> {
    if let NoteAsk::Add { note, .. } = &asked {
        refuse_what_may_not_stand_there(checkout, note)?;
    }
    let number = pull_request_meant(checkout, number)?;
    let (gh, root) = (
        checkout.gh.asking_about(crate::NAME, [number]),
        checkout.root,
    );
    let _held = held(checkout.state_dir, LOCK_FILE)?;
    let Noted {
        repository,
        url,
        is_open,
        is_by_the_viewer,
        left,
    } = noted(&gh, root, number)?;
    ensure!(
        is_by_the_viewer,
        "another account opened #{number}, so its notes are neither shown nor changed here: say what is left in a remark there. {url}"
    );
    ensure!(
        is_open || matches!(asked, NoteAsk::List),
        "#{number} is no longer open, so its notes stay as they are. {url}"
    );
    let (did, left) = match asked {
        NoteAsk::List => (NoteDid::Listed, left),
        NoteAsk::Remove(name) => {
            ensure!(
                left.notes.iter().any(|note| note.name == name),
                "#{number} has no note named {name:?}, and nothing was changed.\n{}",
                listed(&left.notes)
            );
            (NoteDid::TakenOut, left.without(&name)?)
        }
        NoteAsk::Add { note, .. } if left.notes.iter().any(|one| one.name == note.name) => {
            (NoteDid::StoodThere, left)
        }
        NoteAsk::Add { note, another } => {
            refuse_what_closes_an_issue(&note, &repository)?;
            let doubles: Vec<Note> = left
                .notes
                .iter()
                .filter(|one| note.may_double(one))
                .cloned()
                .collect();
            ensure!(
                another || doubles.is_empty(),
                "the note was not added, since it may say the same as what #{number} has already:\n{}\nIf it does, leave it. If it says it better, take the other out with remove and its name first. If it is something else, make the same call with another",
                listed(&doubles)
            );
            (NoteDid::Added, left.with(&note)?)
        }
    };
    if matches!(did, NoteDid::Added | NoteDid::TakenOut) {
        write(&gh, root, number, &left)?;
    }
    Ok(Left {
        number,
        url,
        did,
        notes: left.notes,
    })
}

fn refuse_what_may_not_stand_there(checkout: &Checkout<'_>, note: &Note) -> anyhow::Result<()> {
    let paths = MachinePaths::of(checkout);
    for (what, text) in note.texts() {
        ensure!(
            !text.is_empty(),
            "a note needs a title, a reason and a place in the code, and {what} is empty"
        );
        if let Some((_, path)) = paths.first_in(text) {
            bail!(
                "{what} names a path of this machine, {path}: write it from the top of the repository, or with ~ for the home folder"
            );
        }
        refuse_what_wf_alone_may_write(what, text)?;
    }
    ensure!(
        note.title.chars().count() <= LONGEST_TITLE,
        "the title has more than {LONGEST_TITLE} characters: say the rest in the reason"
    );
    Ok(())
}

fn refuse_what_closes_an_issue(note: &Note, repository: &str) -> anyhow::Result<()> {
    for (what, text) in note.texts() {
        if let Some(issue) = closed_by(text, repository).first() {
            bail!(
                "{what} would have GitHub close {issue} when this merges, since it names it after a word such as fixes: name the issue without such a word before it"
            );
        }
    }
    Ok(())
}

fn listed(notes: &[Note]) -> String {
    let lines: Vec<String> = notes
        .iter()
        .map(|note| {
            let issue = note.issue.as_ref();
            let issue = issue.map(|issue| format!(" [{issue}]"));
            format!(
                "- {}: {}{}",
                note.name,
                note.human(),
                issue.unwrap_or_default()
            )
        })
        .collect();
    lines.join("\n")
}

impl Left {
    fn human(&self, left_notes: LeftNotes) -> String {
        let number = self.number;
        let did = match self.did {
            NoteDid::Added => "The note is in the description. ",
            NoteDid::StoodThere => "That note stood there already, so nothing was changed. ",
            NoteDid::TakenOut => "The note is out of the description. ",
            NoteDid::Listed => "",
        };
        let counted = match self.notes.len() {
            0 => return format!("{did}#{number} leaves nothing for later. {}", self.url),
            1 => String::from("1 note"),
            many => format!("{many} notes"),
        };
        let then = match left_notes {
            LeftNotes::Shown => "shows them",
            LeftNotes::Filed => "files each as an issue",
        };
        format!(
            "{did}#{number} leaves {counted} for later, and once it is merged done {then}. {}\n{}",
            self.url,
            listed(&self.notes)
        )
    }
}
