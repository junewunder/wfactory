use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use jiff::Timestamp;
use serde::Serialize;
use store::Store;
use together::{MadeCommit, Notes, Session};
use tracker::{Tracker, UnitId};
use wf::Hand;
use wf::first_look::WorkTree;

use crate::left::noted::{Its, Noted};
use crate::left::reading::{Commit, commit_at, commit_named};
use crate::recap::minute;

pub const OF: &str = "of";
const COMMIT: &str = "commit";
const LETTERS_OF_A_COMMIT: usize = 10;
const MOST_FILES: usize = 10;
const GIT_LIMIT: std::time::Duration = std::time::Duration::from_mins(1);

pub fn declare() -> Command {
    Command::new(OF)
        .about("Tell which session made a commit, and whose changes it holds")
        .after_help("Before and after each call of a session that may commit, wf compares the logs git keeps of the repository's branches and of the head of each of its work trees, and notes each new commit under the session. It never reads what the call printed, so a quiet commit, one made by a script and one in another work tree are noted too. A commit that a fetch, a pull or a fast-forward brought in is nobody's.\n\nWhen calls of more than one session ran, the commit is that of the session whose changed files it holds, or of each of them. A commit is perhaps a session's when no call running then is seen to ask git for one, since a script or a person may have made it. An amended commit is that of the session that amended it, and the one it replaced is named with its session. A rebased commit leads to the session that wrote the one it replaced, not to the one that rebased. A commit of a unit is answered with the unit, and with a session only when a call of the session ran in the work tree it was made in.\n\nIt also names each other session whose changes, not committed before, are in the files of the commit.\n\nThe answer is not known for a commit from before such notes, for one made while no call ran or in a repository that keeps no such logs, and for one squashed on GitHub. Nothing is changed.")
        .arg(
            Arg::new(COMMIT)
                .value_name("COMMIT")
                .required(true)
                .help("The commit, as git names it: an id, the start of one, a branch or HEAD"),
        )
}

#[derive(Debug, Serialize)]
pub struct OfUnit {
    pub id: UnitId,
    pub title: String,
    pub key: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Maker {
    #[serde(flatten)]
    pub session: Session,
    pub perhaps: bool,
    pub or: Vec<Session>,
}

#[derive(Debug, Serialize)]
pub struct Replaced {
    commit: String,
    pub made_by: Vec<Session>,
}

#[derive(Debug, Serialize)]
pub struct Holds {
    #[serde(flatten)]
    pub session: Session,
    pub perhaps: bool,
    pub files: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Told {
    commit: String,
    pub subject: String,
    pub at: Timestamp,
    known: bool,
    pub units: Vec<OfUnit>,
    pub claimed_elsewhere: BTreeSet<String>,
    pub made_by: Vec<Maker>,
    wrote_a_file_as_it_holds_it: Vec<Session>,
    pub replaces: Vec<Replaced>,
    rebased_by: Vec<Session>,
    pub holds_changes_of: Vec<Holds>,
}

impl Maker {
    fn of(its: &Its<'_>) -> Maker {
        Maker {
            session: its.session.clone(),
            perhaps: its.perhaps,
            or: its
                .others
                .iter()
                .map(|other| other.session.clone())
                .collect(),
        }
    }
}

fn asked_in(hand: &Hand<'_, ()>) -> anyhow::Result<WorkTree> {
    let root = hand.root()?;
    let factorys = WorkTree::around(root)
        .with_context(|| format!("{} is in no git work tree", root.display()))?;
    let here = std::env::current_dir()
        .ok()
        .and_then(|folder| WorkTree::around(&folder))
        .filter(|here| here.repository == factorys.repository);
    Ok(here.unwrap_or(factorys))
}

fn units_of(
    hand: &Hand<'_, ()>,
    here: &WorkTree,
    commits: &[&str],
) -> anyhow::Result<(Vec<OfUnit>, BTreeSet<String>)> {
    let path = hand.state_dir().join(wf::DATABASE_FILE);
    if !path.exists() {
        return Ok((Vec::new(), BTreeSet::new()));
    }
    let mut store = Store::open_to_read(&path).with_context(|| {
        format!(
            "cannot tell whether a unit made it: {} cannot be read",
            path.display()
        )
    })?;
    for commit in commits {
        let found = lane::units_of_commit(store.sql()?, here.folder(), commit, GIT_LIMIT)?;
        if found == lane::UnitsOfCommit::default() {
            continue;
        }
        let tracker = Tracker::new(&mut store);
        let mut units = Vec::new();
        for id in found.units {
            let (unit, _) = tracker.show(id)?;
            units.push(OfUnit {
                id,
                title: unit.title,
                key: unit.key,
            });
        }
        return Ok((units, found.claimed_elsewhere));
    }
    Ok((Vec::new(), BTreeSet::new()))
}

fn told(revision: &str, hand: &Hand<'_, ()>) -> anyhow::Result<Told> {
    let here = asked_in(hand)?;
    let id = commit_at(&here, revision)
        .with_context(|| format!("git knows no commit {revision:?} in {}", here.top))?;
    let commit = commit_named(&here, &id)?;
    let notes = Notes::in_state(hand.state_dir()).all()?;
    told_of(commit, &here, &Noted::of(&notes), hand)
}

pub struct WhoMade<'n> {
    pub units: Vec<OfUnit>,
    pub claimed_elsewhere: BTreeSet<String>,
    pub made: Vec<Its<'n>>,
    came_from: Vec<(&'n Session, &'n MadeCommit)>,
}

impl WhoMade<'_> {
    fn is_a_units(&self) -> bool {
        !(self.units.is_empty() && self.claimed_elsewhere.is_empty())
    }
}

pub fn who_made<'n>(
    commit: &Commit,
    here: &WorkTree,
    noted: &Noted<'n>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<WhoMade<'n>> {
    let made = noted.made(commit);
    let came_from = noted.came_from(commit);
    let mut asked_about = vec![commit.id.as_str()];
    let written_alike = came_from
        .iter()
        .filter(|(_, from)| from.written.as_ref() == Some(&commit.written));
    asked_about.extend(written_alike.map(|(_, from)| from.id.as_str()));
    if made.is_empty() {
        let replaced = came_from.iter().flat_map(|(_, from)| &from.replaced);
        asked_about.extend(replaced.map(String::as_str));
    }
    let mut asked_already = BTreeSet::new();
    asked_about.retain(|id| asked_already.insert(*id));
    let (units, claimed_elsewhere) = units_of(hand, here, &asked_about)?;
    let mut who = WhoMade {
        units,
        claimed_elsewhere,
        made,
        came_from,
    };
    let may_be_a_units = who.is_a_units() || commit.is_no_longer_here();
    if may_be_a_units {
        let came_from = &mut who.came_from;
        came_from.retain(|(_, from)| from.its_call_was_in_that_tree);
        who.made
            .retain(|its| came_from.iter().any(|(session, _)| *session == its.session));
    }
    Ok(who)
}

pub fn told_of(
    commit: Commit,
    here: &WorkTree,
    noted: &Noted<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Told> {
    let who = who_made(&commit, here, noted, hand)?;
    let is_a_units = who.is_a_units();
    let WhoMade {
        units,
        claimed_elsewhere,
        made,
        came_from,
    } = who;
    let mut replaced: BTreeMap<&str, BTreeSet<&Session>> = BTreeMap::new();
    let mut holds: BTreeMap<&Session, (bool, BTreeSet<String>)> = BTreeMap::new();
    let mut rebased_by = BTreeSet::new();
    for (session, from) in &came_from {
        if from.only_replays {
            rebased_by.insert((*session).clone());
        } else if from.id != commit.id {
            replaced.entry(&from.id).or_default().insert(session);
        }
        for work in &from.holds {
            let is_its_only_makers = made.iter().all(|its| *its.session == work.session);
            if made.is_empty() || !is_its_only_makers {
                let (surely, files) = holds.entry(&work.session).or_default();
                *surely |= work.surely;
                files.extend(
                    work.files
                        .iter()
                        .map(|file| file.0.to_string_lossy().into()),
                );
            }
        }
    }
    let wrote = match made.is_empty() && !is_a_units {
        true => noted
            .makers_of_commits(here, std::slice::from_ref(&commit))?
            .into_iter()
            .flatten()
            .map(|its| its.session.clone())
            .collect(),
        false => Vec::new(),
    };
    Ok(Told {
        known: is_a_units || !(made.is_empty() && wrote.is_empty()),
        units,
        claimed_elsewhere,
        made_by: made.iter().map(Maker::of).collect(),
        wrote_a_file_as_it_holds_it: wrote,
        replaces: replaced
            .into_iter()
            .map(|(commit, by)| Replaced {
                commit: commit.to_owned(),
                made_by: by.into_iter().cloned().collect(),
            })
            .collect(),
        rebased_by: rebased_by.into_iter().collect(),
        holds_changes_of: holds
            .into_iter()
            .map(|(session, (surely, files))| Holds {
                session: session.clone(),
                perhaps: !surely,
                files: files.into_iter().collect(),
            })
            .collect(),
        commit: commit.id,
        subject: commit.subject,
        at: commit.at,
    })
}

pub fn print_of(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let revision = matches.get_one::<String>(COMMIT).map_or("", String::as_str);
    let told = told(revision, hand)?;
    hand.show(&told.to_string(), &serde_json::to_value(&told)?)?;
    Ok(ExitCode::SUCCESS)
}

pub fn short(commit: &str) -> String {
    commit.chars().take(LETTERS_OF_A_COMMIT).collect()
}

pub fn on_one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

pub fn named(session: &Session) -> String {
    format!("session {} ({})", session.id, session.app)
}

pub fn all_named(sessions: &[Session], between: &str) -> String {
    let named: Vec<String> = sessions.iter().map(named).collect();
    named.join(between)
}

impl fmt::Display for Told {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Commit {} {:?}, made {}",
            short(&self.commit),
            on_one_line(&self.subject),
            minute(self.at)
        )?;
        for unit in &self.units {
            write!(f, "\n  By unit {} {:?}", unit.id, on_one_line(&unit.title))?;
            if let Some(key) = &unit.key {
                write!(f, " ({key})")?;
            }
        }
        for key in &self.claimed_elsewhere {
            write!(f, "\n  By a unit that is not in this state, for {key}")?;
        }
        let mut told_together = BTreeSet::new();
        for maker in &self.made_by {
            if maker.or.is_empty() {
                let perhaps = if maker.perhaps { "Perhaps by" } else { "By" };
                write!(f, "\n  {perhaps} {}", named(&maker.session))?;
                continue;
            }
            let all: BTreeSet<&Session> = maker.or.iter().chain([&maker.session]).collect();
            if told_together.insert(all.clone()) {
                let all: Vec<Session> = all.into_iter().cloned().collect();
                write!(f, "\n  By {}", all_named(&all, " or "))?;
            }
        }
        if !self.wrote_a_file_as_it_holds_it.is_empty() {
            let all = all_named(&self.wrote_a_file_as_it_holds_it, " and ");
            write!(
                f,
                "\n  Who made it is not known, but it holds a file just as {all} left it"
            )?;
        }
        if !self.known {
            write!(f, "\n  By: not known")?;
        }
        for replaced in &self.replaces {
            let by = all_named(&replaced.made_by, " or ");
            write!(f, "\n  Replaces {}, by {by}", short(&replaced.commit))?;
        }
        if !self.rebased_by.is_empty() {
            write!(f, "\n  Rebased by {}", all_named(&self.rebased_by, " or "))?;
        }
        for holds in &self.holds_changes_of {
            let shown: Vec<String> = holds
                .files
                .iter()
                .take(MOST_FILES)
                .map(|file| on_one_line(file))
                .collect();
            let had = if holds.perhaps {
                "had perhaps changed"
            } else {
                "had changed"
            };
            write!(
                f,
                "\n  Holds files that {} {had}: {}",
                named(&holds.session),
                shown.join(", ")
            )?;
            if holds.files.len() > MOST_FILES {
                let more = holds.files.len() - MOST_FILES;
                write!(f, " and {more} more, which --json lists")?;
            }
        }
        Ok(())
    }
}
