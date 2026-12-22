use std::path::PathBuf;

use machines::experiment::State;

use crate::{BadId, Id};

#[derive(Debug, thiserror::Error)]
pub enum Problem {
    #[error("cannot read {}: make it readable: {why}", path.display())]
    Unreadable { path: PathBuf, why: std::io::Error },
    #[error("{} is named for no experiment: rename it to its id: {why}", path.display())]
    BadFileName { path: PathBuf, why: BadId },
    #[error(
        "{} says its id is {says}: a record's file is named by its id, so correct the id or the file's name", path.display()
    )]
    OtherId { path: PathBuf, says: Id },
    #[error(
        "{} is not an experiment record: correct it where the message points, removing or respelling a key it does not know: {why}", path.display()
    )]
    Unparsed {
        path: PathBuf,
        why: Box<toml::de::Error>,
    },
    #[error(
        "{}{} missing while {before} exists: ids run from {} with no gap, so restore each deleted record and close it as abandoned, or give {before} the id {first} if there never was one", path.display(), through(*first, *last), Id::FIRST
    )]
    Gap {
        path: PathBuf,
        first: Id,
        last: Id,
        before: Id,
    },
    #[error(
        "{} has or had the name {name:?}, which {first} has or had too: give it a name no other experiment has used, ignoring case", path.display()
    )]
    SharedName {
        path: PathBuf,
        name: String,
        first: Id,
    },
    #[error(
        "{} has the parent {parent}, which does not exist: correct the parent's id or remove the parent", path.display()
    )]
    NoParent { path: PathBuf, parent: Id },
    #[error(
        "{} is its own ancestor, by the parents {}: correct or remove the parent that is wrong", path.display(), chain(through)
    )]
    ParentLoop { path: PathBuf, through: Vec<Id> },
    #[error(
        "{} is closed without its {}: write what is missing, or correct the status", path.display(), missing.join(", ")
    )]
    ClosedWithout {
        path: PathBuf,
        missing: Vec<&'static str>,
    },
    #[error(
        "{} is {status} and already has its {}: only a closed record has these, so remove them or correct the status", path.display(), found.join(", ")
    )]
    ConcludedEarly {
        path: PathBuf,
        status: State,
        found: Vec<&'static str>,
    },
}

#[derive(Debug, thiserror::Error)]
#[error("{}", lines(.0))]
pub struct Problems(pub Vec<Problem>);

fn through(first: Id, last: Id) -> String {
    if first == last {
        String::from(" is")
    } else {
        format!(" to {last}.toml are")
    }
}

fn chain(ids: &[Id]) -> String {
    let ids: Vec<String> = ids.iter().map(Id::to_string).collect();
    ids.join(" -> ")
}

fn lines(problems: &[Problem]) -> String {
    let lines: Vec<String> = problems.iter().map(Problem::to_string).collect();
    lines.join("\n")
}
