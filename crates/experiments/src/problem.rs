use std::path::PathBuf;

use machines::experiment::State;

use crate::text::SCOPE_TEXT_MAX_WORDS;
use crate::{ArmCounts, BadId, Id, MAX_FINDINGS};

const KEEP_LONG_MATERIAL: &str =
    "keep long material with the trial evidence under the state directory";

pub(crate) fn ways_to_change_design(id: Id, status: State) -> String {
    let close_first = if status == State::Running {
        "close it with experiment close, then "
    } else {
        ""
    };
    format!(
        "Take one of two ways to change the design. Reopen it: {close_first}run experiment reopen {id} with the --evidence that calls for it, change the design in its record and run experiment start {id}. Or start a new experiment that replaces it: {close_first}run experiment new with --replaces {id}."
    )
}

#[derive(Debug, thiserror::Error)]
pub enum Problem {
    #[error("cannot read {}: make it readable: {why}", path.display())]
    Unreadable { path: PathBuf, why: std::io::Error },
    #[error("{} is named for no {noun}: rename it to its id: {why}", path.display())]
    BadFileName {
        path: PathBuf,
        noun: &'static str,
        why: BadId,
    },
    #[error(
        "{} says its id is {says}: a record's file is named by its id, so correct the id or the file's name", path.display()
    )]
    OtherId { path: PathBuf, says: String },
    #[error(
        "{} is not an {noun} record: correct it where the message points, adding a key it lacks and removing or respelling one it does not know: {why}", path.display()
    )]
    Unparsed {
        path: PathBuf,
        noun: &'static str,
        why: Box<toml::de::Error>,
    },
    #[error(
        "{}{} missing while {before} exists: {advice}, or give {before} the id {first} if there never was one", path.display(), through(first, last)
    )]
    Gap {
        path: PathBuf,
        first: String,
        last: String,
        before: String,
        advice: String,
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
        "{} replaces {title}, which is {status}: only a closed experiment can be replaced, so give this record another relation, such as extends, until experiment close has closed {title}", path.display()
    )]
    ReplacesUnclosed {
        path: PathBuf,
        title: String,
        status: State,
    },
    #[error(
        "{} replaces {title}, which {first} replaces too: at most one experiment can, so give one of the two another relation or another parent", path.display()
    )]
    ReplacedTwice {
        path: PathBuf,
        title: String,
        first: String,
    },
    #[error(
        "{} is closed without its {}: write what is missing, or correct the status", path.display(), missing.join(", ")
    )]
    ClosedWithout {
        path: PathBuf,
        missing: Vec<&'static str>,
    },
    #[error(
        "{} has an earlier closing, number {nth} from the top, without its {}: write what it said and what evidence reopened it", path.display(), missing.join(", ")
    )]
    EarlierWithout {
        path: PathBuf,
        nth: usize,
        missing: Vec<&'static str>,
    },
    #[error(
        "{} is {status} and already has its {}: only a closed record has these. If it was closed, set its status back to closed and run experiment reopen, which keeps them as an earlier closing; if it never was, remove them", path.display(), found.join(", ")
    )]
    ConcludedEarly {
        path: PathBuf,
        status: State,
        found: Vec<&'static str>,
    },
    #[error(
        "The verdict counts for arm {:?} in {} do not add up to {} trials. Correct trials or the counts for passes ({}), fails ({}) and no_verdict ({}).",
        counts.arm, path.display(), counts.trials, counts.passes, counts.fails, counts.no_verdict
    )]
    WrongTrialCount { path: PathBuf, counts: ArmCounts },
    #[error(
        "{} has usage.trials = {trials}, but the trial total across arms is {total}. Correct usage.trials or the trial_counts for this closing.", path.display()
    )]
    WrongUsageTotal {
        path: PathBuf,
        trials: usize,
        total: u128,
    },
    #[error(
        "{title} is {status}, but its design is not the one it started with: its question, baseline, change, friction, cases, session_budget, stop_rule or arms in {} no longer match its design_fingerprint. Put the design back. {}", path.display(), ways_to_change_design(*id, *status)
    )]
    DesignChanged {
        path: PathBuf,
        id: Id,
        title: String,
        status: State,
    },
    #[error(
        "{title} is running without a design_fingerprint in {}, so a change to its design would go unseen: put the line back if it was removed, or set its status to open and run experiment start {id}, which writes it", path.display()
    )]
    NoFingerprint {
        path: PathBuf,
        id: Id,
        title: String,
    },
    #[error(
        "{} has {count} words in {field}, over the {limit} it may hold: write a short summary there, and {KEEP_LONG_MATERIAL}", path.display()
    )]
    TooLong {
        path: PathBuf,
        field: String,
        count: usize,
        limit: usize,
    },
    #[error(
        "{} has {count} findings in {field}, over the {MAX_FINDINGS} a closing may hold: join or drop the lesser ones, and {KEEP_LONG_MATERIAL}", path.display()
    )]
    TooManyFindings {
        path: PathBuf,
        field: String,
        count: usize,
    },
    #[error(
        "{} names {} outside the repo in {field}, over the 0 it may hold: {}. The record is public and the path exists on one machine, so say in words what it holds or write a path from the repo's root, and {KEEP_LONG_MATERIAL}", path.display(), paths(found.len()), found.join(", ")
    )]
    PathOutsideRepo {
        path: PathBuf,
        field: String,
        found: Vec<String>,
    },
    #[error(
        "{} does not say its {}: every field of an adoption but default_arm is required, so write what is missing, also to say that nothing was replaced", path.display(), missing.join(", ")
    )]
    Unstated {
        path: PathBuf,
        missing: Vec<&'static str>,
    },
    #[error("{} has a title that spans lines: give it on one line", path.display())]
    TitleSpansLines { path: PathBuf },
    #[error(
        "{} has the evidence {evidence}, which does not exist: cite an experiment that experiment list shows", path.display()
    )]
    NoEvidence { path: PathBuf, evidence: Id },
    #[error(
        "{} has the evidence {title}, which is {standing}: an adoption rests only on experiments closed as supported or refuted, so cite others, or adopt once this one has such an outcome", path.display()
    )]
    UnsettledEvidence {
        path: PathBuf,
        title: String,
        standing: String,
    },
    #[error(
        "{} has the scope {scope:?}, which is no path from the repo's root: write it as git ls-files does there, such as docs/harness.md", path.display()
    )]
    ScopeNotFromRoot { path: PathBuf, scope: String },
    #[error(
        "{} has the scope {scope}, which does not exist: correct the path, or put the file back if what was adopted there is still meant to hold", path.display()
    )]
    NoScope { path: PathBuf, scope: String },
    #[error(
        "{} has the scope {scope}, which cannot be read: name a file of text, or a path without a text: {why}", path.display()
    )]
    UnreadableScope {
        path: PathBuf,
        scope: String,
        why: std::io::Error,
    },
    #[error(
        "{} has a text that {scope} does not contain: copy it exactly as the file has it, line breaks and escapes too, or put it back in the file: {text:?}", path.display()
    )]
    NoScopeText {
        path: PathBuf,
        scope: String,
        text: String,
    },
    #[error(
        "{} has {count} words of text from {scope}, over the {SCOPE_TEXT_MAX_WORDS} it may hold: quote only the sentence that carries the change", path.display()
    )]
    LongScopeText {
        path: PathBuf,
        scope: String,
        count: usize,
    },
    #[error(
        "{} gives the default arm one fingerprint before and after, so the arm did not change: correct one of the two, or leave both out", path.display()
    )]
    SameArm { path: PathBuf },
}

#[derive(Debug, thiserror::Error)]
#[error("{}", lines(.0))]
pub struct Problems(pub Vec<Problem>);

impl Problems {
    pub(crate) fn none_in(problems: Vec<Problem>) -> Result<(), Problems> {
        if problems.is_empty() {
            Ok(())
        } else {
            Err(Problems(problems))
        }
    }
}

fn paths(count: usize) -> String {
    format!("{count} path{}", if count == 1 { "" } else { "s" })
}

fn through(first: &str, last: &str) -> String {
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
