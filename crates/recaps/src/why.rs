mod asked;
mod blame;
mod shown;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use lane::PullRequestOfCommit;
use together::{Note, Notes, Session};
use wf::first_look::{WorkTree, work_tree_holding};
use wf::{Hand, LinesNamed};

use self::asked::Transcripts;
use self::blame::{Part, ToIgnore, blame, is_in};
use self::shown::{BySession, Commit, How, PullRequests, ShownPart, UnitOfIt, Why};
use crate::hand_over::quoted;
use crate::left::noted::Noted;
use crate::left::reading::{self, commit_at, commit_named};
use crate::left::sessions::Sessions;
use crate::of_commit::{OfUnit, on_one_line, told_of, units_of};

pub fn tells_of_lines(lines: &LinesNamed, hand: &Hand<'_, ()>) -> anyhow::Result<()> {
    let why = why(lines, hand)?;
    hand.show(&why.in_words(), &serde_json::to_value(&why)?)
}

fn tree_of(file: &Path, hand: &Hand<'_, ()>) -> anyhow::Result<(WorkTree, PathBuf)> {
    let whole = std::env::current_dir()
        .context("cannot tell which folder this runs in")?
        .join(file);
    anyhow::ensure!(
        whole.symlink_metadata().is_ok_and(|there| there.is_file()),
        "there is no file {}",
        whole.display()
    );
    let (tree, path) = work_tree_holding(&whole)
        .with_context(|| format!("{} is in no git work tree", whole.display()))?;
    let root = hand.root()?;
    let is_the_factorys =
        WorkTree::around(root).is_some_and(|factorys| factorys.repository == tree.repository);
    anyhow::ensure!(
        is_the_factorys,
        "{} is in another repository than {}, and its sessions are noted there: run why of that repository's factory in its checkout",
        whole.display(),
        root.display()
    );
    Ok((tree, path))
}

fn why(lines: &LinesNamed, hand: &Hand<'_, ()>) -> anyhow::Result<Why> {
    let (here, path) = tree_of(&lines.file, hand)?;
    let to_ignore = ToIgnore::of(&here);
    let parts = blame(&here, &path, lines, &to_ignore)?;
    let notes = Notes::in_state(hand.state_dir()).all()?;
    let noted = Noted::of(&notes);
    let commits: BTreeSet<&str> = parts
        .iter()
        .filter_map(|part| part.from.commit.as_deref())
        .collect();
    let mut asking = Asking {
        hand,
        here: &here,
        notes: &notes,
        noted: &noted,
        pull_requests: pull_requests_of(&commits, &here, hand),
        transcripts: Transcripts::new(hand, &here, &notes),
    };
    let parts = parts
        .into_iter()
        .map(|part| match &part.from.commit {
            None => asking.of_no_commit(&part),
            Some(commit) => asking.of_a_commit(commit, &part, to_ignore.names(commit)),
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(Why {
        file: path.to_string_lossy().into_owned(),
        work_tree: here.top.clone(),
        parts,
    })
}

type FoundPullRequests = Result<BTreeMap<String, Vec<PullRequestOfCommit>>, String>;

fn pull_requests_of(
    commits: &BTreeSet<&str>,
    here: &WorkTree,
    hand: &Hand<'_, ()>,
) -> FoundPullRequests {
    if commits.is_empty() {
        return Ok(BTreeMap::new());
    }
    let repository = lane::github_repository(here.folder())?;
    let commits: Vec<&str> = commits.iter().copied().collect();
    let gh = hand.gh().impatient();
    lane::pull_requests_of_commits(&gh, here.folder(), &repository, &commits)
        .map_err(|error| error.to_string())
}

struct Asking<'a> {
    hand: &'a Hand<'a, ()>,
    here: &'a WorkTree,
    notes: &'a [Note],
    noted: &'a Noted<'a>,
    pull_requests: FoundPullRequests,
    transcripts: Transcripts<'a>,
}

#[derive(Default)]
struct Named(Vec<(Session, How, bool)>);

impl Named {
    fn add(&mut self, session: &Session, how: How, perhaps: bool) {
        match self.0.iter_mut().find(|(known, ..)| known == session) {
            Some((_, known, was_perhaps)) if *known == how => *was_perhaps &= perhaps,
            Some(_) => {}
            None => self.0.push((session.clone(), how, perhaps)),
        }
    }
}

fn as_shown(units: Vec<OfUnit>) -> anyhow::Result<Vec<UnitOfIt>> {
    let factory = wf::executable()?.to_string_lossy().into_owned();
    Ok(units
        .into_iter()
        .map(|unit| UnitOfIt {
            command: quoted(&[&factory, "tracker", "show", &unit.id.to_string()]),
            id: unit.id,
            title: unit.title,
            key: unit.key,
        })
        .collect())
}

impl Asking<'_> {
    fn by(&mut self, named: Named, file: &Path, until: Option<Timestamp>) -> Vec<BySession> {
        let mut by: Vec<BySession> = named
            .0
            .into_iter()
            .map(|(session, how, perhaps)| BySession {
                asked: self.transcripts.asked(&session, file, until),
                session,
                how,
                perhaps,
                is_open: None,
            })
            .collect();
        by.sort_by_key(|by| by.asked.first_changed_the_file_at.is_none());
        by
    }

    fn of_no_commit(&mut self, part: &Part) -> anyhow::Result<ShownPart> {
        let file = &part.from.file;
        let left = self.noted.who_left(self.here, &[file])?;
        let mut named = Named::default();
        let mut changed_since_by_someone_not_known = false;
        for its in left.iter().flatten() {
            named.add(its.session, How::ChangedTheFileSince, its.perhaps);
            changed_since_by_someone_not_known |= its.changed_since_by_someone_not_known;
        }
        let mut by = self.by(named, file, None);
        let mut sessions = Sessions::new(self.hand, self.notes, &[])?;
        for one in &mut by {
            one.is_open = Some(sessions.is_open(&one.session)?);
        }
        by.sort_by_key(|one| one.is_open != Some(true));
        Ok(ShownPart {
            lines: part.lines.clone(),
            file_then: file.to_string_lossy().into_owned(),
            commit: None,
            units: Vec::new(),
            claimed_elsewhere: BTreeSet::new(),
            sessions: by,
            changed_since_by_someone_not_known,
        })
    }

    fn of_a_commit(
        &mut self,
        id: &str,
        part: &Part,
        is_to_be_ignored: bool,
    ) -> anyhow::Result<ShownPart> {
        let file = &part.from.file;
        let mut commit = commit_named(self.here, id)?;
        let told = told_of(commit.clone(), self.here, self.noted, self.hand)?;
        let mut units = told.units;
        let mut claimed_elsewhere = told.claimed_elsewhere;
        let mut named = Named::default();
        for maker in &told.made_by {
            named.add(&maker.session, How::MadeTheCommit, maker.perhaps);
        }
        for session in told.replaces.iter().flat_map(|replaced| &replaced.made_by) {
            let has_changed_it = self
                .transcripts
                .asked(session, file, Some(told.at))
                .first_changed_the_file_at;
            if has_changed_it.is_some() {
                named.add(session, How::MadeACommitItReplaced, false);
            }
        }
        for holds in told.holds_changes_of {
            if is_in(&holds.files, file) {
                named.add(&holds.session, How::HadChangedTheFile, holds.perhaps);
            }
        }
        let pull_requests = match &self.pull_requests {
            Ok(found) => PullRequests::found(found.get(id).cloned().unwrap_or_default()),
            Err(why) => PullRequests::not_known(why, &told.subject),
        };
        let is_known = !named.0.is_empty() || !units.is_empty() || !claimed_elsewhere.is_empty();
        if !is_known {
            let made_into_it = pull_requests.found.iter().flatten();
            let of_it: Vec<&str> = made_into_it
                .filter(|one| one.was_made_into(id))
                .flat_map(|one| &one.commits)
                .map(String::as_str)
                .collect();
            (units, claimed_elsewhere) = self.made_the_commits(&of_it, &mut named)?;
        }
        if named.0.is_empty() && units.is_empty() && claimed_elsewhere.is_empty() {
            commit.files.retain(|held| held.path == *file);
            let left_it_so = self
                .noted
                .makers_of_commits(self.here, std::slice::from_ref(&commit))?;
            for its in left_it_so.into_iter().flatten() {
                named.add(its.session, How::LeftTheFileAsTheCommitHoldsIt, its.perhaps);
            }
        }
        Ok(ShownPart {
            lines: part.lines.clone(),
            file_then: file.to_string_lossy().into_owned(),
            sessions: self.by(named, file, Some(told.at)),
            commit: Some(Commit {
                id: id.to_owned(),
                subject: on_one_line(&told.subject),
                at: told.at,
                is_to_be_ignored,
                pull_requests,
            }),
            units: as_shown(units)?,
            claimed_elsewhere,
            changed_since_by_someone_not_known: false,
        })
    }

    fn made_the_commits(
        &self,
        commits: &[&str],
        named: &mut Named,
    ) -> anyhow::Result<(Vec<OfUnit>, BTreeSet<String>)> {
        let (there, gone): (Vec<&str>, Vec<&str>) = commits
            .iter()
            .partition(|commit| commit_at(self.here, commit).is_some());
        let mut all: Vec<reading::Commit> = Vec::new();
        for id in &there {
            all.push(commit_named(self.here, id)?);
        }
        all.extend(gone.iter().map(|id| reading::Commit::no_longer_here(id)));
        for commit in &all {
            for its in self.noted.made(commit) {
                named.add(its.session, How::MadeACommitOfThePullRequest, its.perhaps);
            }
        }
        units_of(self.hand, self.here, &there)
    }
}
