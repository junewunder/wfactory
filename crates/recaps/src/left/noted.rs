use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde::Serialize;
use together::{Changed, Content, Made, Note, Session, Whose, content_of};
use wf::first_look::WorkTree;

use super::reading::{Blob, Commit, blobs_at, fits_a_line, sha256_of};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    Before,
    Since,
    AtOnce,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Other {
    pub session: Session,
    pub changed_it: When,
}

#[derive(Debug, Clone)]
pub struct Its<'a> {
    pub session: &'a Session,
    pub perhaps: bool,
    pub others: Vec<Other>,
    pub changed_since_by_someone_not_known: bool,
}

type ByOneSession<'a, T> = Vec<(&'a Session, &'a T)>;

pub struct Noted<'a> {
    changed: HashMap<&'a Path, ByOneSession<'a, Changed>>,
    stashes: HashMap<&'a str, ByOneSession<'a, Made>>,
    commits: HashMap<&'a str, ByOneSession<'a, Made>>,
    commits_as_written: HashMap<&'a str, ByOneSession<'a, Made>>,
}

struct Held {
    since: i64,
    blob: Option<String>,
}

struct AtHead {
    newest_first: Vec<Held>,
    content: Option<Content>,
}

impl AtHead {
    fn since(&self) -> Option<i64> {
        self.newest_first.first().map(|held| held.since)
    }

    fn same_as_now_by(&self, second: i64) -> Option<i64> {
        let now = self.newest_first.first()?;
        self.newest_first
            .iter()
            .find(|held| held.since <= second && held.blob == now.blob)
            .map(|held| held.since)
    }

    fn uncommitted_since(&self, second: i64) -> i64 {
        let then = || {
            self.newest_first
                .iter()
                .find(|held| held.since <= second)
                .map(|held| held.since)
        };
        self.same_as_now_by(second).or_else(then).unwrap_or(second)
    }
}

impl<'a> Noted<'a> {
    pub fn of(notes: &'a [Note]) -> Noted<'a> {
        let mut noted = Noted {
            changed: HashMap::new(),
            stashes: HashMap::new(),
            commits: HashMap::new(),
            commits_as_written: HashMap::new(),
        };
        for note in notes {
            for changed in &note.changed {
                let of_path = noted.changed.entry(&changed.path).or_default();
                of_path.push((&note.session, changed));
            }
            for (found, made) in [
                (&mut noted.stashes, &note.stashes),
                (&mut noted.commits, &note.commits),
            ] {
                for made in made {
                    let of_id = found.entry(&made.id).or_default();
                    of_id.push((&note.session, made));
                }
            }
            for made in &note.commits {
                if let Some(written) = &made.written {
                    let as_written = noted.commits_as_written.entry(written).or_default();
                    as_written.push((&note.session, made));
                }
            }
        }
        noted
    }

    pub fn makers_of_stash(&self, id: &str) -> Vec<Its<'a>> {
        makers(self.stashes.get(id))
    }

    fn made(&self, commit: &Commit) -> Vec<Its<'a>> {
        match self.commits.get(commit.id.as_str()) {
            Some(made) => makers(Some(made)),
            None => makers_before_a_rewrite(self.commits_as_written.get(commit.written.as_str())),
        }
    }

    pub fn makers_of_commits(
        &self,
        here: &WorkTree,
        commits: &[Commit],
    ) -> anyhow::Result<Vec<Vec<Its<'a>>>> {
        let noted_files = |commit: &Commit| {
            commit
                .files
                .iter()
                .filter_map(|file| match &file.blob {
                    Blob::Is(id) => Some((id.clone(), self.changed.get(file.path.as_path())?)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let by_nobodys_call: Vec<_> = commits
            .iter()
            .filter(|commit| self.made(commit).is_empty())
            .flat_map(noted_files)
            .collect();
        let blobs = by_nobodys_call.iter().map(|(id, _)| id.as_str()).collect();
        let contents = sha256_of(here, &blobs)?;
        Ok(commits
            .iter()
            .map(|commit| {
                let made = self.made(commit);
                if !made.is_empty() {
                    return made;
                }
                let mut wrote: Vec<Its<'a>> = Vec::new();
                for (id, changed) in noted_files(commit) {
                    let content = contents.get(&id).cloned().map(Content::Sha256);
                    for (session, change) in changed {
                        let is_in_it = Some(&change.content) == content.as_ref()
                            && change.at.as_second() <= commit.at.as_second();
                        if is_in_it && !wrote.iter().any(|its| its.session == *session) {
                            wrote.push(Its::made(session, &change.whose));
                        }
                    }
                }
                wrote
            })
            .collect())
    }

    pub fn who_left(&self, tree: &WorkTree, paths: &[&Path]) -> anyhow::Result<Vec<Vec<Its<'a>>>> {
        let here = |path: &&Path| -> ByOneSession<'a, Changed> {
            self.changed
                .get(path)
                .into_iter()
                .flatten()
                .filter(|(_, changed)| changed.work_tree == tree.folder())
                .copied()
                .collect()
        };
        let noted: Vec<_> = paths.iter().map(here).collect();
        let known: Vec<&Path> = paths
            .iter()
            .zip(&noted)
            .filter(|(_, noted)| !noted.is_empty())
            .map(|(path, _)| *path)
            .collect();
        let at_head = at_head(tree, &known)?;
        paths
            .iter()
            .zip(noted)
            .map(|(path, noted)| match at_head.get(*path) {
                Some(at_head) => still_there(&tree.folder().join(path), at_head, noted),
                None => Ok(Vec::new()),
            })
            .collect()
    }
}

impl<'a> Its<'a> {
    fn made(session: &'a Session, whose: &Whose) -> Its<'a> {
        let others = match whose {
            Whose::OneOf(all) => all
                .iter()
                .filter(|other| *other != session)
                .map(|other| Other {
                    session: other.clone(),
                    changed_it: When::AtOnce,
                })
                .collect(),
            Whose::Its | Whose::PerhapsIts => Vec::new(),
        };
        Its {
            session,
            perhaps: *whose != Whose::Its,
            others,
            changed_since_by_someone_not_known: false,
        }
    }
}

fn makers<'a>(made: Option<&ByOneSession<'a, Made>>) -> Vec<Its<'a>> {
    made.into_iter()
        .flatten()
        .map(|(session, made)| Its::made(session, &made.whose))
        .collect()
}

fn makers_before_a_rewrite<'a>(made: Option<&ByOneSession<'a, Made>>) -> Vec<Its<'a>> {
    let newest_of_each: BTreeMap<&Session, &Made> = made.into_iter().flatten().copied().collect();
    let all: Vec<Session> = newest_of_each.keys().copied().cloned().collect();
    newest_of_each
        .into_iter()
        .map(|(session, made)| match all.len() {
            1 => Its::made(session, &made.whose),
            _ => Its::made(session, &Whose::OneOf(all.clone())),
        })
        .collect()
}

fn at_head(tree: &WorkTree, paths: &[&Path]) -> anyhow::Result<HashMap<PathBuf, AtHead>> {
    let mut moves = together::moves_of_head(tree)?;
    moves.dedup_by(|later, earlier| later.to == earlier.to);
    moves.reverse();
    let asked: Vec<&Path> = paths
        .iter()
        .copied()
        .filter(|path| !moves.is_empty() && fits_a_line(path.as_os_str().as_bytes()))
        .collect();
    let places: Vec<(&str, &Path)> = asked
        .iter()
        .flat_map(|path| moves.iter().map(|moved| (moved.to.as_str(), *path)))
        .collect();
    let blobs = blobs_at(tree, &places)?;
    let of_each: Vec<&[Option<String>]> = blobs.chunks(moves.len().max(1)).collect();
    let now: HashSet<&str> = of_each
        .iter()
        .filter_map(|blobs| blobs.first()?.as_deref())
        .collect();
    let contents = sha256_of(tree, &now)?;
    let mut found: HashMap<PathBuf, AtHead> = asked
        .iter()
        .zip(of_each)
        .map(|(path, blobs)| {
            let now = blobs.first().cloned().flatten();
            let mut newest_first: Vec<Held> = Vec::new();
            for (blob, moved) in blobs.iter().zip(&moves) {
                let since = moved.at.as_second();
                match newest_first.last_mut() {
                    Some(held) if held.blob == *blob => held.since = since,
                    _ => newest_first.push(Held {
                        since,
                        blob: blob.clone(),
                    }),
                }
            }
            let at_head = AtHead {
                newest_first,
                content: match now {
                    Some(id) => contents.get(&id).cloned().map(Content::Sha256),
                    None => Some(Content::Deleted),
                },
            };
            (path.to_path_buf(), at_head)
        })
        .collect();
    for path in paths {
        found.entry(path.to_path_buf()).or_insert(AtHead {
            newest_first: Vec::new(),
            content: None,
        });
    }
    Ok(found)
}

fn still_there<'a>(
    file: &Path,
    at_head: &AtHead,
    noted: ByOneSession<'a, Changed>,
) -> anyhow::Result<Vec<Its<'a>>> {
    if noted.is_empty() {
        return Ok(Vec::new());
    }
    let now = content_of(file)?;
    let is_as_at_head = |changed: &Changed| at_head.content.as_ref() == Some(&changed.content);
    let back_at = noted
        .iter()
        .filter(|(_, changed)| is_as_at_head(changed))
        .map(|(_, changed)| changed.at)
        .max();
    let still_holds = |changed: &Changed| {
        changed.content == now
            && match now {
                Content::Sha256(_) => true,
                Content::Deleted => at_head.same_as_now_by(changed.at.as_second()).is_some(),
                Content::NotRead => false,
            }
    };
    let held_since = noted
        .iter()
        .filter(|(_, changed)| still_holds(changed))
        .map(|(_, changed)| changed.at)
        .max();
    let was_committed = |changed: &Changed| {
        let second = changed.at.as_second();
        match held_since {
            Some(held) if changed.at <= held => {
                second < at_head.uncommitted_since(held.as_second())
            }
            _ => at_head.since().is_some_and(|since| second < since),
        }
    };
    let mut last: Vec<(&Session, &Changed)> = Vec::new();
    for (session, changed) in noted {
        let was_settled = back_at.is_some_and(|back| changed.at <= back) || was_committed(changed);
        if was_settled {
            continue;
        }
        last.retain(|(known, _)| *known != session);
        last.push((session, changed));
    }
    let Some(newest) = last.iter().map(|(_, changed)| changed.at).max() else {
        return Ok(Vec::new());
    };
    let is_as_left = last.iter().any(|(_, changed)| {
        changed.at == newest && (changed.content == now || changed.content == Content::NotRead)
    }) || now == Content::NotRead;
    Ok(last
        .iter()
        .map(|(session, changed)| {
            let mut its = Its::made(session, &changed.whose);
            for (other, theirs) in last.iter().filter(|(other, _)| other != session) {
                let changed_it = match theirs.at.cmp(&changed.at) {
                    std::cmp::Ordering::Less => When::Before,
                    std::cmp::Ordering::Equal => When::AtOnce,
                    std::cmp::Ordering::Greater => When::Since,
                };
                its.others.retain(|known| known.session != **other);
                its.others.push(Other {
                    session: (*other).clone(),
                    changed_it,
                });
            }
            its.changed_since_by_someone_not_known = !is_as_left;
            its
        })
        .collect())
}
