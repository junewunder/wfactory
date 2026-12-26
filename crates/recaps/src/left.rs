mod at_a_stop;
mod in_a_file;
mod landed;
pub mod noted;
pub mod reading;
pub mod sessions;
mod shown;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use clap::ArgMatches;
use jiff::Timestamp;
use together::{Notes, Session};
use wf::Hand;
use wf::first_look::WorkTree;

pub use self::at_a_stop::{EveryKind, Kind, LEAVING, ToldOf, tells_a_session_what_it_leaves};
use self::landed::Landed;
use self::noted::{Its, Noted, PossiblePartialCommits};
pub(crate) use self::reading::names_of_stashes;
use self::reading::{
    Commit, FileLeft, Stash, Tree, commit_at, commits_on_no_remote, stashes, trees_of,
};
use self::sessions::{Sessions, Unit, Units};
use self::shown::{InATree, InStash, Left, LeftBy, OnNoRemote, ShownFile};

pub fn print_left(_: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let left = left(hand)?;
    hand.show(&left.to_string(), &serde_json::to_value(&left)?)?;
    Ok(ExitCode::SUCCESS)
}

struct DefaultBranch {
    anywhere: Vec<String>,
    where_commits_land: Vec<String>,
    without_a_remote: Option<String>,
}

impl DefaultBranch {
    fn of(here: &WorkTree, hand: &Hand<'_, ()>) -> anyhow::Result<DefaultBranch> {
        let lane::Repo { remote, branch, .. } = hand.default_branch()?;
        let is_there = |name: &String| commit_at(here, name).is_some();
        let tracked = Some(format!("refs/remotes/{remote}/{branch}")).filter(is_there);
        let own = Some(format!("refs/heads/{branch}")).filter(is_there);
        let has_no_remote = here.git(&["remote"], None, None)?.is_empty();
        let without_a_remote = own.clone().filter(|_| has_no_remote);
        Ok(DefaultBranch {
            where_commits_land: tracked
                .clone()
                .or(without_a_remote.clone())
                .into_iter()
                .collect(),
            anywhere: tracked.into_iter().chain(own).collect(),
            without_a_remote,
        })
    }
}

#[derive(Default)]
struct Found {
    by: BTreeMap<Session, LeftBy>,
    not_known: LeftBy,
    of_open_sessions: BTreeSet<Session>,
}

impl Found {
    fn add(
        &mut self,
        sessions: &mut Sessions<'_>,
        makers: Vec<Its<'_>>,
        mut put: impl FnMut(&mut LeftBy, Option<Its<'_>>),
    ) -> anyhow::Result<()> {
        if makers.is_empty() {
            put(&mut self.not_known, None);
        }
        for its in makers {
            if sessions.is_open(its.session)? {
                self.of_open_sessions.insert(its.session.clone());
            } else {
                let left = self.by.entry(its.session.clone()).or_default();
                put(left, Some(its));
            }
        }
        Ok(())
    }
}

fn unlanded(files: &[FileLeft], landed: &Landed, at: Timestamp) -> Option<Vec<ShownFile>> {
    let left: Vec<ShownFile> = files
        .iter()
        .filter(|file| !landed.holds(file, at))
        .map(|file| ShownFile::of(file, None))
        .collect();
    (!left.is_empty()).then_some(left)
}

fn left(hand: &Hand<'_, ()>) -> anyhow::Result<Left> {
    let root = hand.root()?;
    let here = WorkTree::around(root)
        .with_context(|| format!("{} is in no git work tree", root.display()))?;
    let units = Units::in_state(hand.state_dir())?;
    let all_trees = trees_of(&here)?;
    let mut trees = Vec::new();
    let mut left_out = Vec::new();
    let mut under_way = BTreeSet::new();
    for tree in all_trees {
        match units.of(tree.tree.folder()) {
            Unit::None => trees.push(tree),
            Unit::MadeByWf => left_out.push(tree),
            Unit::UnderWay(unit) => {
                under_way.insert(unit);
                left_out.push(tree);
            }
        }
    }
    let notes = Notes::in_state(hand.state_dir()).all()?;
    let noted = Noted::of(&notes);
    let mut sessions = Sessions::new(hand, &notes, &left_out)?;
    let default = DefaultBranch::of(&here, hand)?;
    let mut found = Found::default();

    let uncommitted = trees
        .iter()
        .map(|tree| Ok((tree, tree.uncommitted()?)))
        .collect::<anyhow::Result<Vec<(&Tree, Vec<reading::Uncommitted>)>>>()?;
    let stashes = stashes(&here)?;
    let commits = commits_on_no_remote(
        &here,
        &trees,
        &left_out.iter().collect::<Vec<_>>(),
        default.without_a_remote.as_deref(),
    )?;
    let of_files = uncommitted.iter().flat_map(|(_, files)| files);
    let oldest = of_files
        .map(|file| file.at)
        .chain(stashes.iter().map(|stash| stash.at))
        .min();
    let landed = Landed::in_branches(&here, &as_strs(&default.anywhere), oldest)?;
    for (tree, files) in uncommitted {
        let files: Vec<_> = files
            .into_iter()
            .filter(|file| !landed.holds(&file.file, file.at))
            .collect();
        let paths: Vec<&Path> = files.iter().map(|file| file.file.path.as_path()).collect();
        let makers = noted.who_left(
            &tree.tree,
            &paths,
            PossiblePartialCommits::OfClosedSessions(&mut sessions),
        )?;
        for (file, makers) in files.iter().zip(makers) {
            found.add(&mut sessions, makers, |left, its| {
                InATree::among(&mut left.uncommitted, tree)
                    .add(ShownFile::of(&file.file, its.as_ref()), file.at);
            })?;
        }
    }
    for stash in &stashes {
        add_stash(&mut found, &mut sessions, stash, &noted, &landed)?;
    }
    let oldest = commits.iter().map(|commit| commit.at).min();
    let landed = Landed::in_branches(&here, &as_strs(&default.where_commits_land), oldest)?;
    let mut unlanded_commits: Vec<(Commit, Vec<ShownFile>)> = Vec::new();
    let left_of_each = landed.left_of_each(&here, &commits)?;
    for (commit, files) in commits.into_iter().zip(left_of_each) {
        if !files.is_empty() {
            let files = files.iter().map(|file| ShownFile::of(file, None)).collect();
            unlanded_commits.push((commit, files));
        }
    }
    let (commits, files): (Vec<Commit>, Vec<_>) = unlanded_commits.into_iter().unzip();
    let makers = noted.makers_of_commits(&here, &commits)?;
    for ((commit, files), makers) in commits.iter().zip(files).zip(makers) {
        found.add(&mut sessions, makers, |left, its| {
            left.commits
                .push(OnNoRemote::of(commit, files.clone(), its.as_ref()));
        })?;
    }
    let mut by = Vec::new();
    for (session, left) in found.by {
        by.push(sessions.about(session, left)?);
    }
    by.sort_by_key(|entry| std::cmp::Reverse(entry.last_known_at()));
    Ok(Left {
        sessions: by,
        session_not_known: found.not_known,
        open_sessions_left_out: found.of_open_sessions.len(),
        units_under_way_left_out: under_way.len(),
    })
}

fn as_strs(names: &[String]) -> Vec<&str> {
    names.iter().map(String::as_str).collect()
}

fn add_stash(
    found: &mut Found,
    sessions: &mut Sessions<'_>,
    stash: &Stash,
    noted: &Noted<'_>,
    landed: &Landed,
) -> anyhow::Result<()> {
    let files = match unlanded(&stash.files, landed, stash.at) {
        None if !stash.files.is_empty() => return Ok(()),
        files => files.unwrap_or_default(),
    };
    found.add(sessions, noted.makers_of_stash(&stash.id), |left, its| {
        left.stashes
            .push(InStash::of(stash, files.clone(), its.as_ref()));
    })
}
