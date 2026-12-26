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
use crate::left::noted::{Noted, PossiblePartialCommits};
use crate::left::reading::{self, commit_at, commit_named};
use crate::left::sessions::Sessions;
use crate::of_commit::{OfUnit, WhoMade, on_one_line, told_of, who_made};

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
        let left = self
            .noted
            .who_left(self.here, &[file], PossiblePartialCommits::Include)?;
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
        let made_into_it: Vec<&str> = pull_requests
            .found
            .iter()
            .flatten()
            .flat_map(PullRequestOfCommit::commits_it_was_made_from)
            .map(String::as_str)
            .collect();
        for id in made_into_it {
            let who = self.who_made(id)?;
            for its in who.made {
                named.add(its.session, How::MadeACommitOfThePullRequest, its.perhaps);
            }
            for unit in who.units {
                if units.iter().all(|known| known.id != unit.id) {
                    units.push(unit);
                }
            }
            claimed_elsewhere.extend(who.claimed_elsewhere);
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

    fn who_made(&self, id: &str) -> anyhow::Result<WhoMade<'_>> {
        let commit = match commit_at(self.here, id) {
            Some(_) => commit_named(self.here, id)?,
            None => reading::Commit::no_longer_here(id),
        };
        who_made(&commit, self.here, self.noted, self.hand)
    }
}
