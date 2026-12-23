use std::path::PathBuf;

use machines::experiment::State;

use crate::text::SCOPE_TEXT_MAX_WORDS;
use crate::{AdoptionId, ArmCounts, BadId, BadSlug, Id, MAX_FINDINGS, Migration, Pinned, Slug};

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
        "{} is not {} record: correct it where the message points, adding a key it lacks and removing or respelling one it does not know: {why}", path.display(), with_article(noun)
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
        "{} does not say its {}: every field of an adoption but issue, rewords and default_arm is required, so write what is missing, also to say that nothing was replaced", path.display(), missing.join(", ")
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
        "{} has the evidence {title}, which is {standing}: only an experiment closed as supported or refuted is evidence, so cite others, or {otherwise}", path.display()
    )]
    UnsettledEvidence {
        path: PathBuf,
        title: String,
        standing: String,
        otherwise: &'static str,
    },
    #[error(
        "{} rests on an issue alone and has {scope} in its scope: an issue is evidence only for a change to {} or {}, so cite an experiment closed as supported or refuted, or take {scope} out", path.display(), Pinned::GroundRules.path(), Pinned::AgentsMd.path()
    )]
    OnlyAnIssue { path: PathBuf, scope: String },
    #[error(
        "{} names {scope:?}, which is no path from the repo's root: write it as git ls-files does there, such as docs/harness.md", path.display()
    )]
    ScopeNotFromRoot { path: PathBuf, scope: String },
    #[error(
        "{} has the scope {scope}, which does not exist: correct the path, or put the file back if what was adopted there is still meant to hold", path.display()
    )]
    NoScope { path: PathBuf, scope: String },
    #[error(
        "{} names {scope}, which cannot be read: name a file of text, or a path without a text: {why}", path.display()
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
    #[error(
        "{} does not say its {}: write what is missing. A retirement says what it retires, that this is no longer needed, by experiments in evidence or a sentence in observed, and what would bring it back in return_when", path.display(), missing.join(", ")
    )]
    UnstatedRetirement {
        path: PathBuf,
        missing: Vec<&'static str>,
    },
    #[error(
        "{title} retires {scope}, which still exists: delete it, or drop the retirement by deleting {} if {scope} is needed after all. It was to return when: {return_when}", path.display()
    )]
    StillExists {
        path: PathBuf,
        title: String,
        scope: String,
        return_when: String,
    },
    #[error(
        "{claim}, but {scope} still contains it: take the text out of that file, or drop the retirement by deleting {} if it is needed after all. It was to return when: {return_when}. The text: {text:?}", path.display()
    )]
    StillInFile {
        path: PathBuf,
        claim: String,
        scope: String,
        text: String,
        return_when: String,
    },
    #[error(
        "{} retires the adoption {adoption}, which does not exist: a retired adoption keeps its file, so restore {} if it was deleted, or correct the id to one that experiment adoptions shows", path.display(), file.display()
    )]
    NoAdoption {
        path: PathBuf,
        adoption: AdoptionId,
        file: PathBuf,
    },
    #[error(
        "{} retires {adoption}, which {first} retires too: keep one of the two", path.display()
    )]
    RetiredTwice {
        path: PathBuf,
        adoption: String,
        first: String,
    },
    #[error(
        "{} says the route {route} was moved back, number {nth} from the top of its returned, without the {} of that: write in reason why it was moved back, and in evidence the experiments it had been on the new side by", path.display(), missing.join(" and the ")
    )]
    ReturnedWithout {
        path: PathBuf,
        route: Slug,
        nth: usize,
        missing: Vec<&'static str>,
    },
    #[error(
        "{title} retires {scope}, but {} still trusts its old implementation, {old}, for {}: advance each of these with migration advance {} <ROUTE> --evidence <ID> before the retirement, or put {old} back if it is gone and drop the retirement by deleting {}", migration.titled(), routes_named(&migration.on_the_old_side()), migration.slug(), path.display(), old = migration.old.path
    )]
    StillTrusted {
        path: PathBuf,
        title: String,
        scope: String,
        migration: Box<Migration>,
    },
    #[error("{} is named for no migration: rename it to a slug: {why}", path.display())]
    BadMigrationName { path: PathBuf, why: BadSlug },
    #[error(
        "{} does not say its {}: write what is missing. A migration says its title, the name and the path of its old and of its new implementation, and at least one [[route]]", path.display(), missing.join(", ")
    )]
    UnstatedMigration {
        path: PathBuf,
        missing: Vec<&'static str>,
    },
    #[error(
        "{} lists the route {route} twice, so which side is authoritative for it cannot be told: keep one of the two, or rename one if it is another situation", path.display()
    )]
    RouteListedTwice { path: PathBuf, route: Slug },
    #[error(
        "{} has the route {route} on the new side without evidence: cite in its evidence an experiment closed as supported that proved this route, or put it on the old side with authoritative = \"old\" and what would advance it in advance_when", path.display()
    )]
    NewWithoutEvidence { path: PathBuf, route: Slug },
    #[error(
        "{} has the route {route} on the old side and does not say what would advance it: write that in its advance_when", path.display()
    )]
    OldWithoutAdvance { path: PathBuf, route: Slug },
    #[error(
        "{} has the route {route} on the new side by {title}, which is {standing}: only an experiment closed as supported moves a route, so move it back with migration return {migration} {route} --reason <TEXT>, or cite one that proved this route", path.display()
    )]
    UnsupportedRoute {
        path: PathBuf,
        migration: Slug,
        route: Slug,
        title: String,
        standing: String,
    },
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

fn with_article(noun: &str) -> String {
    let article = if noun.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    };
    format!("{article} {noun}")
}

fn paths(count: usize) -> String {
    format!("{count} path{}", if count == 1 { "" } else { "s" })
}

fn routes_named(routes: &[Slug]) -> String {
    let names: Vec<String> = routes.iter().map(Slug::to_string).collect();
    let noun = if names.len() == 1 {
        "the route"
    } else {
        "the routes"
    };
    format!("{noun} {}", names.join(", "))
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
