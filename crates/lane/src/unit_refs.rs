use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use machines::unit::State;
use tracker::{Unit, UnitId};

use crate::git::Git;
use crate::lander::delete_ref;
use crate::work::unit_of_ref;
use crate::workspace::{TreesHeld, holders_among};
use crate::{BROUGHT_REFS, CANDIDATE_REFS, Error, PR_REFS, Repo, START_REFS, Setup, UNDO_REFS};

const HEAD: &str = "HEAD";
const NAMES_A_REF: &str = "ref: ";

#[derive(Debug)]
pub(crate) struct NothingToDelete {
    finished: Vec<Finished>,
    kept: BTreeSet<String>,
    kept_by: Option<KeptBy>,
}

#[derive(Debug, PartialEq, Eq)]
struct Finished {
    unit: UnitId,
    attempt: u32,
    state: State,
}

#[derive(Debug, PartialEq, Eq)]
struct KeptBy {
    heads: BTreeMap<PathBuf, String>,
    remote_branch: Option<String>,
    packed_refs_written: Option<SystemTime>,
}

impl NothingToDelete {
    fn still_holds(&self, finished: &[Finished], repo: &Repo) -> bool {
        self.finished == finished
            && (self.kept.is_empty()
                || self.kept_by.is_some()
                    && self.kept_by == KeptBy::now(repo).map(|now| now.of(&self.kept)))
    }
}

impl KeptBy {
    fn now(repo: &Repo) -> Option<KeptBy> {
        let git_dir = repo.root.join(".git");
        if !git_dir.is_dir() {
            return None;
        }
        let linked = std::fs::read_dir(git_dir.join("worktrees"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|tree| tree.path().join(HEAD));
        let heads = std::iter::once(git_dir.join(HEAD))
            .chain(linked)
            .filter_map(|head| {
                let holds = read_trimmed(&head)?;
                Some((head, holds.strip_prefix(NAMES_A_REF)?.to_owned()))
            })
            .collect();
        let remote_branch = git_dir
            .join("refs/remotes")
            .join(&repo.remote)
            .join(&repo.branch);
        Some(KeptBy {
            heads,
            remote_branch: read_trimmed(&remote_branch),
            packed_refs_written: std::fs::metadata(git_dir.join("packed-refs"))
                .and_then(|packed| packed.modified())
                .ok(),
        })
    }

    fn of(mut self, kept: &BTreeSet<String>) -> KeptBy {
        self.heads.retain(|_, name| kept.contains(name));
        self
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    Some(std::fs::read_to_string(path).ok()?.trim().to_owned())
}

pub(crate) fn delete_of_finished(
    setup: &mut Setup<'_>,
    git: &Git<'_>,
    trees: TreesHeld,
    units: &[Unit],
    last_look: Option<NothingToDelete>,
) -> Result<Vec<String>, Error> {
    let finished: Vec<Finished> = units
        .iter()
        .filter(|unit| matches!(unit.state, State::Done | State::Dropped))
        .map(|unit| Finished {
            unit: unit.id,
            attempt: unit.attempt,
            state: unit.state,
        })
        .collect();
    if let Some(last_look) = last_look
        && last_look.still_holds(&finished, &setup.repo)
    {
        setup.watched.refs = Some(last_look);
        return Ok(Vec::new());
    }
    let kept_by = KeptBy::now(&setup.repo);
    let root = &setup.repo.root;
    let branches = format!("refs/heads/{}", tracker::BRANCH_PREFIX);
    let listed = git.run(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            CANDIDATE_REFS,
            START_REFS,
            UNDO_REFS,
            PR_REFS,
            BROUGHT_REFS,
            &branches,
        ],
    )?;
    let owners = tracker::branch_owners(setup.store.sql()?)?;
    let undos = tracker::newest_undo_of_each(setup.store.sql()?)?;
    let brought = tracker::unit_of_each_brought_head(setup.store.sql()?)?;
    let of_finished: Vec<(&str, &Finished)> = listed
        .lines()
        .filter_map(|name| {
            let owner = match name.strip_prefix("refs/heads/") {
                Some(branch) => owners.get(branch).copied(),
                None => match (undone_of_ref(name), name.strip_prefix(BROUGHT_REFS)) {
                    (Some(undone), _) => undos.get(&undone).copied(),
                    (None, Some(head)) => brought.get(head).copied(),
                    (None, None) => unit_of_ref(name),
                },
            }?;
            Some((name, finished.iter().find(|found| found.unit == owner)?))
        })
        .collect();
    let listed = if of_finished.is_empty() {
        Vec::new()
    } else {
        git.bytes(root, &git_places::LISTS_TREES, None)?
    };
    drop(trees);
    let mut deleted = Vec::new();
    let mut kept = BTreeSet::new();
    for (name, owner) in of_finished {
        if !holders_among(&listed, name).is_empty() || keeps_finished_work(setup, git, owner, name)?
        {
            kept.insert(name.to_owned());
            continue;
        }
        delete_ref(git, root, name)?;
        tracing::info!(name: "tidy.deleted_ref", unit = owner.unit.0, git_ref = name, "tidy.deleted_ref");
        deleted.push(name.to_owned());
    }
    setup.watched.refs = Some(NothingToDelete {
        finished,
        kept_by: kept_by.map(|kept_by| kept_by.of(&kept)),
        kept,
    });
    Ok(deleted)
}

fn undone_of_ref(name: &str) -> Option<UnitId> {
    let digits = name.strip_prefix(UNDO_REFS)?.strip_prefix('t')?;
    Some(UnitId(digits.parse().ok()?))
}

fn keeps_finished_work(
    setup: &Setup<'_>,
    git: &Git<'_>,
    owner: &Finished,
    name: &str,
) -> Result<bool, Error> {
    if name.starts_with("refs/heads/")
        && crate::work_start::began_in_a_session(git, &setup.repo, name)?
    {
        return Ok(true);
    }
    if owner.state != State::Done
        || !name.starts_with("refs/heads/")
        || tracker::landed_commit(setup.store.sql()?, owner.unit)?.is_some()
    {
        return Ok(false);
    }
    let tracking = format!("refs/remotes/{}/{}", setup.repo.remote, setup.repo.branch);
    let on_the_remote = git
        .ran(
            &setup.repo.root,
            &["merge-base", "--is-ancestor", name, &tracking],
        )?
        .code
        == Some(0);
    if !on_the_remote {
        tracing::debug!(
            name: "tidy.kept_finished_branch",
            unit = owner.unit.0,
            git_ref = name,
            "tidy.kept_finished_branch"
        );
    }
    Ok(!on_the_remote)
}
