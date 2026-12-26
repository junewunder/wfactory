use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::Serialize;
use together::{Changed, Content, Made, MadeCommit, Note, Session, Whose, content_of};
use wf::first_look::WorkTree;

use super::in_a_file::is_still_in;
use super::reading::{Blob, Commit, blobs_at, contents_of, fits_a_line, sha256_of};
use super::sessions::Sessions;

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

pub enum PossiblePartialCommits<'s, 'a> {
    Include,
    OfClosedSessions(&'s mut Sessions<'a>),
    Omit,
}

impl PossiblePartialCommits<'_, '_> {
    fn includes(&mut self, session: &Session) -> anyhow::Result<bool> {
        Ok(match self {
            Self::Include => true,
            Self::OfClosedSessions(sessions) => !sessions.is_open(session)?,
            Self::Omit => false,
        })
    }
}

pub struct Noted<'a> {
    changed: HashMap<&'a Path, ByOneSession<'a, Changed>>,
    stashes: HashMap<&'a str, ByOneSession<'a, Made>>,
    commits: HashMap<&'a str, ByOneSession<'a, MadeCommit>>,
    commits_as_written: HashMap<&'a str, ByOneSession<'a, MadeCommit>>,
}

struct Held {
    since: i64,
    blob: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TakenBack<'h> {
    from: Option<&'h str>,
    to: Option<&'h str>,
}

struct AtHead {
    newest_first: Vec<Held>,
    content: Option<Content>,
}

impl AtHead {
    fn last_committed_note(
        &self,
        tree: &WorkTree,
        noted: &ByOneSession<'_, Changed>,
        since: Timestamp,
    ) -> anyhow::Result<Option<Timestamp>> {
        let earlier = self
            .newest_first
            .iter()
            .skip(1)
            .filter(|held| held.since >= since.as_second());
        let blobs = earlier
            .clone()
            .filter_map(|held| held.blob.as_deref())
            .collect();
        let hashes = sha256_of(tree, &blobs)?;
        let mut committed = HashMap::new();
        for held in earlier {
            if let Some(hash) = held.blob.as_ref().and_then(|id| hashes.get(id)) {
                committed.entry(hash).or_insert(held.since);
            }
        }
        let versions = noted.iter().flat_map(|(_, change)| {
            change
                .earlier
                .iter()
                .map(|v| (v.at, &v.content))
                .chain([(change.at, &change.content)])
        });
        Ok(versions
            .filter_map(|(at, content)| {
                let Content::Sha256(hash) = content else {
                    return None;
                };
                let matches = self.content.as_ref() == Some(content)
                    || committed
                        .get(hash)
                        .is_some_and(|second| *second >= at.as_second());
                matches.then_some(at)
            })
            .max())
    }

    fn has_not_moved_since(&self, second: i64) -> bool {
        self.newest_first
            .first()
            .is_none_or(|now| now.since <= second)
    }

    fn taken_back_since(&self, second: i64) -> Option<TakenBack<'_>> {
        self.same_as_now_by(second)?;
        let (now, before) = self.newest_first.split_first()?;
        let from = before
            .iter()
            .rfind(|held| held.since >= second && held.blob != now.blob)
            .or(before.first())?;
        Some(TakenBack {
            from: from.blob.as_deref(),
            to: now.blob.as_deref(),
        })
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
            for made in &note.stashes {
                let of_id = noted.stashes.entry(&made.id).or_default();
                of_id.push((&note.session, made));
            }
            for made in &note.commits {
                let of_id = noted.commits.entry(&made.id).or_default();
                of_id.push((&note.session, made));
                if let Some(written) = made.written.as_ref().filter(|_| !made.only_replays) {
                    let as_written = noted.commits_as_written.entry(written).or_default();
                    as_written.push((&note.session, made));
                }
            }
        }
        noted
    }

    pub fn makers_of_stash(&self, id: &str) -> Vec<Its<'a>> {
        let made = self.stashes.get(id).into_iter().flatten();
        made.map(|(session, made)| Its::made(session, &made.whose))
            .collect()
    }

    pub fn notes_on(&self, commit: &str) -> &[(&'a Session, &'a MadeCommit)] {
        self.commits.get(commit).map_or(&[], Vec::as_slice)
    }

    pub fn made(&self, commit: &Commit) -> Vec<Its<'a>> {
        let wrote = self.wrote(&commit.id, &mut HashSet::new());
        if wrote.is_empty()
            && self
                .notes_on(&commit.id)
                .iter()
                .all(|(_, made)| made.only_replays)
        {
            return makers_before_a_rewrite(self.commits_as_written.get(commit.written.as_str()));
        }
        wrote
    }

    pub fn came_from(&self, commit: &Commit) -> Vec<(&'a Session, &'a MadeCommit)> {
        let mut found = self.notes_on(&commit.id).to_vec();
        if found
            .iter()
            .all(|(_, made)| made.only_replays && made.replaced.is_empty())
        {
            let as_written = self.commits_as_written.get(commit.written.as_str());
            found.extend(as_written.into_iter().flatten());
        }
        let mut seen: HashSet<&str> = found.iter().map(|(_, made)| made.id.as_str()).collect();
        let mut nth = 0;
        while let Some((_, made)) = found.get(nth).copied() {
            for replaced in &made.replaced {
                if seen.insert(replaced) {
                    found.extend(self.notes_on(replaced));
                }
            }
            nth += 1;
        }
        found
    }

    fn wrote(&self, commit: &str, seen: &mut HashSet<&'a str>) -> Vec<Its<'a>> {
        let mut found: Vec<Its<'a>> = Vec::new();
        for (session, made) in self.notes_on(commit) {
            let its = match made.only_replays {
                false => vec![Its::made(session, &made.whose)],
                true if seen.insert(&made.id) => {
                    let replaced = made.replaced.iter();
                    replaced.flat_map(|old| self.wrote(old, seen)).collect()
                }
                true => Vec::new(),
            };
            for its in its {
                match found.iter_mut().find(|known| known.session == its.session) {
                    Some(known) => known.perhaps &= its.perhaps,
                    None => found.push(its),
                }
            }
        }
        found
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

    pub fn who_left(
        &self,
        tree: &WorkTree,
        paths: &[&Path],
        mut partial: PossiblePartialCommits<'_, '_>,
    ) -> anyhow::Result<Vec<Vec<Its<'a>>>> {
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
                Some(at_head) => still_there(tree, path, at_head, noted, &mut partial),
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

fn makers_before_a_rewrite<'a>(made: Option<&ByOneSession<'a, MadeCommit>>) -> Vec<Its<'a>> {
    let newest_of_each: BTreeMap<&Session, &MadeCommit> =
        made.into_iter().flatten().copied().collect();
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

impl TakenBack<'_> {
    fn is_still_in_the_file(self, tree: &WorkTree, now: &[u8]) -> anyhow::Result<bool> {
        let blobs = self.from.into_iter().chain(self.to).collect();
        let contents = contents_of(tree, &blobs)?;
        let content = |blob: Option<&str>| match blob {
            Some(id) => contents.get(id).map(Vec::as_slice),
            None => Some(&[][..]),
        };
        Ok(content(self.from)
            .zip(content(self.to))
            .is_some_and(|(from, to)| is_still_in(now, from, to)))
    }
}

fn bytes_now(file: &Path, now: &Content) -> Option<Vec<u8>> {
    match now {
        Content::Deleted => Some(Vec::new()),
        Content::NotRead => None,
        Content::Sha256(_) if file.is_symlink() => {
            Some(file.read_link().ok()?.into_os_string().into_vec())
        }
        Content::Sha256(_) => std::fs::read(file).ok(),
    }
}

fn still_there<'a>(
    tree: &WorkTree,
    path: &Path,
    at_head: &AtHead,
    noted: ByOneSession<'a, Changed>,
    partial: &mut PossiblePartialCommits<'_, '_>,
) -> anyhow::Result<Vec<Its<'a>>> {
    if noted.is_empty() {
        return Ok(Vec::new());
    }
    let file = tree.folder().join(path);
    let now = content_of(&file)?;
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
    let head_moved = |changed: &Changed| {
        let second = changed.at.as_second();
        let is_in_what_is_held = held_since.is_some_and(|held| {
            changed.at <= held && second >= at_head.uncommitted_since(held.as_second())
        });
        !is_in_what_is_held && !at_head.has_not_moved_since(second)
    };
    let mut still_in_it: HashMap<TakenBack<'_>, bool> = HashMap::new();
    let mut still_in_file = |taken_back| -> anyhow::Result<bool> {
        let entry = match still_in_it.entry(taken_back) {
            std::collections::hash_map::Entry::Occupied(known) => return Ok(*known.get()),
            std::collections::hash_map::Entry::Vacant(entry) => entry,
        };
        let is_in_it = match bytes_now(&file, &now) {
            Some(bytes) => taken_back.is_still_in_the_file(tree, &bytes)?,
            None => false,
        };
        entry.insert(is_in_it);
        Ok(is_in_it)
    };
    let could_be_partial =
        matches!(at_head.content, Some(Content::Sha256(_))) && matches!(now, Content::Sha256(_));
    let mut last: Vec<(&Session, &Changed, bool)> = Vec::new();
    for &(session, changed) in &noted {
        if back_at.is_some_and(|back| changed.at <= back) {
            continue;
        }
        let possibly_partial = if head_moved(changed) {
            match at_head.taken_back_since(changed.at.as_second()) {
                Some(taken_back) if still_in_file(taken_back)? => false,
                None if could_be_partial
                    && matches!(changed.content, Content::Sha256(_))
                    && partial.includes(session)? =>
                {
                    true
                }
                _ => continue,
            }
        } else {
            false
        };
        last.retain(|(known, ..)| *known != session);
        last.push((session, changed, possibly_partial));
    }
    let oldest_possible = last
        .iter()
        .filter(|(_, _, partial)| *partial)
        .map(|(_, changed, _)| changed.at)
        .min();
    if let Some(since) = oldest_possible
        && let Some(through) = at_head.last_committed_note(tree, &noted, since)?
    {
        last.retain(|(_, changed, partial)| !partial || changed.at > through);
    }
    let Some(newest) = last.iter().map(|(_, changed, _)| changed.at).max() else {
        return Ok(Vec::new());
    };
    let is_as_left = last.iter().any(|(_, changed, _)| {
        changed.at == newest && (changed.content == now || changed.content == Content::NotRead)
    }) || now == Content::NotRead;
    Ok(last
        .iter()
        .map(|(session, changed, partial)| {
            let mut its = Its::made(session, &changed.whose);
            its.perhaps |= partial;
            for (other, theirs, _) in last.iter().filter(|(other, ..)| other != session) {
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
