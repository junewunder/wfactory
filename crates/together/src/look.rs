use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use wf::first_look::WorkTree;
use wf::hook::{Call, Ended, Event};

use crate::calls::{Calls, NotedCall};
use crate::command::place_of;
use crate::git::{self, Baseline, CommittedHere, Heads, KnownFile, Listed, Since};
use crate::kept::{Folder, Locked};
use crate::note::{self, Changed, Committed, Content, Found, LookedAfter, Made, Session};
use crate::on_disk::{Budget, Seen, changed_at, look_at};
use crate::own_call::Began;
use crate::path_text::AnyPath;
use crate::stashes::{StashesBefore, made_since_the_last_look};
use crate::whose::{Could, When, how_likely, makers, was_named, whose_commit};

#[derive(Debug, Clone, Default)]
pub struct SeenAfterACall {
    pub changed: Vec<Changed>,
    pub began: Option<Began>,
}

pub struct Looker<'a> {
    locked: &'a Locked<'a>,
    tree: WorkTree,
    known: Option<Baseline>,
}

#[derive(Default)]
struct Candidate {
    is_uncommitted: bool,
    is_new: bool,
}

struct Moved<'a> {
    top: &'a Path,
    since: i64,
}

impl Looker<'_> {
    pub fn at_a_start(folder: &Folder, event: &Event) -> anyhow::Result<()> {
        match WorkTree::around(&event.folder) {
            Some(tree) => Looker::now(&folder.lock()?, tree),
            None => Ok(()),
        }
    }

    pub fn now(locked: &Locked<'_>, tree: WorkTree) -> anyhow::Result<()> {
        let mut calls = Calls::read(locked)?;
        let known = git::baseline_of(locked, &tree)?;
        Looker {
            locked,
            tree,
            known,
        }
        .look(&mut calls)
    }

    pub fn while_others_run(
        folder: &Folder,
        tree: &WorkTree,
        session: &Session,
    ) -> anyhow::Result<()> {
        let is_anothers =
            |call: &NotedCall| call.session != *session && git::is_in(tree, &call.work_tree);
        if !Calls::under_way(folder)?.iter().any(is_anothers) {
            return Ok(());
        }
        let locked = folder.lock()?;
        let mut calls = Calls::read(&locked)?;
        let known = git::baseline_of(&locked, tree)?;
        Looker {
            locked: &locked,
            tree: tree.clone(),
            known,
        }
        .look(&mut calls)
    }

    pub fn after_a_call(
        locked: &Locked<'_>,
        event: &Event,
        (call, how): (&Call, &Ended),
    ) -> anyhow::Result<SeenAfterACall> {
        let mut calls = Calls::read(locked)?;
        let ended = locked.time_files_get_now()?;
        let noted = calls.answer(event, (call, how), ended)?;
        let tree = match noted.and_then(|nth| calls.0.get(nth)) {
            Some(noted) => WorkTree::around(Path::new(&noted.work_tree)),
            None => place_of(event, call).map(|place| place.tree),
        };
        let Some(tree) = tree else {
            return Ok(SeenAfterACall::default());
        };
        let known = git::baseline_of(locked, &tree)?;
        if noted.is_none() {
            let only = place_of(event, call).and_then(|place| place.only);
            let (after, heads) = match &known {
                Some(known) => (known.at, known.heads.clone()),
                None => (ended, Heads::of(&tree)?),
            };
            calls.add_one_whose_beginning_was_missed(
                event,
                (call, how),
                (tree.top.clone(), only),
                (
                    after,
                    heads,
                    StashesBefore::at_the_last_look(locked, &tree)?,
                ),
                ended,
            )?;
        }
        calls.write(locked)?;
        let nth = noted.unwrap_or(calls.0.len() - 1);
        let top = tree.folder().to_path_buf();
        let began = calls.0.get(nth).map(|noted| Began {
            at: noted.began,
            work_tree: top.clone(),
            log_bytes: noted.heads_before.log_bytes.unwrap_or_default(),
        });
        Looker {
            locked,
            tree,
            known,
        }
        .look(&mut calls)?;
        let began_at = as_time(began.as_ref().map_or(ended, |began| began.at))?;
        let mut note = note::read_or_empty(locked, &Session::of(event))?;
        note.changed
            .retain(|changed| changed.work_tree == top && changed.at >= began_at);
        Ok(SeenAfterACall {
            changed: note.changed,
            began,
        })
    }

    fn look(self, calls: &mut Calls) -> anyhow::Result<()> {
        let at = self.locked.time_files_get_now()?;
        calls.give_up_the_dead(at)?;
        let heads = Heads::of(&self.tree)?;
        let status = git::status(&self.tree)?;
        let here: Vec<&NotedCall> = calls
            .0
            .iter()
            .filter(|call| git::is_in(&self.tree, &call.work_tree))
            .collect();
        let committed = self.committed_during(&here, status.head.as_deref())?;
        let uncommitted_files = status.uncommitted.len();
        let candidates = self.candidates(&here, status.uncommitted, committed.files);
        let known: HashMap<&OsStr, &KnownFile> = self
            .known
            .iter()
            .flat_map(|known| &known.files)
            .map(|file| (file.path.0.as_os_str(), file))
            .collect();
        let first_call = here.iter().map(|call| call.began).min();
        let moved = Moved {
            top: self.tree.folder(),
            since: self
                .known
                .as_ref()
                .map(|known| known.at)
                .or(first_call)
                .unwrap_or(at),
        };
        let mut budget = Budget::of_one_look();
        let mut files = Vec::new();
        let mut found: BTreeMap<Session, Found> = BTreeMap::new();
        for commit in &committed.commits {
            for (session, whose) in whose_commit(&here, commit) {
                found.entry(session).or_default().committed.push(Committed {
                    work_tree: self.tree.folder().to_path_buf(),
                    id: commit.id.clone(),
                    at: commit.at,
                    whose,
                });
            }
        }
        for (path, candidate) in candidates {
            let path = PathBuf::from(path);
            let file = self.tree.folder().join(&path);
            let there = look_at(&file)?;
            let seen = there.as_ref().map(Seen::of);
            let was = known.get(path.as_os_str()).copied();
            if let Some(was) = was
                && was.seen == seen
            {
                if candidate.is_uncommitted {
                    files.push(was.clone());
                }
                continue;
            }
            let when = moved.when(&path, there.as_ref(), was, &candidate)?;
            let is_worth_opening =
                self.known.is_none() || when.is_some_and(|when| when.time() >= moved.since);
            let sha256 = there
                .as_ref()
                .filter(|_| is_worth_opening)
                .and_then(|there| budget.hash(&file, there));
            if !is_as_it_was(was, seen, sha256.as_deref())
                && !is_a_known_folder(was, there.as_ref())
                && let Some(when) = when
            {
                let content = match (&there, &sha256) {
                    (None, _) => Content::Deleted,
                    (Some(_), Some(sha256)) => Content::Sha256(sha256.clone()),
                    (Some(_), None) => Content::NotRead,
                };
                let could = Could::have_changed(&here, &path, when);
                let mut likely = how_likely(&here, &path, when);
                for (session, whose) in could.whose() {
                    let named_by_its_call = was_named(&here, &session, &path, when);
                    let likely = likely.remove(&session).unwrap_or_default();
                    found.entry(session).or_default().changed.push(Changed {
                        work_tree: self.tree.folder().to_path_buf(),
                        path: path.clone(),
                        at: as_time(when.time())?,
                        content: content.clone(),
                        mode: seen.map(|seen| seen.mode),
                        whose,
                        named_by_its_call,
                        likely,
                        most_likely: could.most_likely().cloned(),
                        earlier: Vec::new(),
                    });
                }
            }
            if candidate.is_uncommitted {
                files.push(KnownFile {
                    path: AnyPath(path),
                    seen: seen.map(|seen| seen.trusted_before(at)),
                    sha256,
                });
            }
        }
        tracing::info!(
            name: "together.looked",
            work_tree = self.tree.top,
            uncommitted = uncommitted_files,
            opened = budget.opened,
            changed = found.values().map(|found| found.changed.len()).sum::<usize>(),
            sessions = found.values().filter(|found| !found.changed.is_empty()).count(),
            "together.looked"
        );
        for (session, commit) in self.commits_by(&here, &heads, &committed.written)? {
            found.entry(session).or_default().commits.push(commit);
        }
        for (session, stash) in made_since_the_last_look(self.locked, &self.tree, &calls.0)? {
            found.entry(session).or_default().stashes.push(stash);
        }
        for call in &here {
            if let Some(looked_after) = self.looked_after(call, at)? {
                let of_session = found.entry(call.session.clone()).or_default();
                of_session.looked_after.push(looked_after);
            }
        }
        for (session, found) in found {
            note::add_what_a_look_found(self.locked, &session, found)?;
        }
        let baseline = Baseline {
            at,
            head: status.head,
            heads,
            files,
        };
        git::keep_baseline(self.locked, &self.tree, &baseline)?;
        calls.0.retain(|call| {
            !git::is_in(&self.tree, &call.work_tree) || call.ended.is_none_or(|ended| ended > at)
        });
        calls.write(self.locked)
    }

    fn looked_after(&self, call: &NotedCall, at: i64) -> anyhow::Result<Option<LookedAfter>> {
        let nothing_to_compare_with = self.known.is_none() && call.beginning_was_missed();
        let Some(id) = &call.id else {
            return Ok(None);
        };
        if call.state.awaits_its_answer() || nothing_to_compare_with {
            return Ok(None);
        }
        Ok(Some(LookedAfter {
            call: id.clone(),
            work_tree: self.tree.folder().to_path_buf(),
            at: as_time(at)?,
            had_ended: call.ended.is_some_and(|ended| ended <= at),
        }))
    }

    fn committed_during(
        &self,
        here: &[&NotedCall],
        head: Option<&str>,
    ) -> anyhow::Result<CommittedHere> {
        let Some(from) = self.log_bytes_before(here) else {
            return Ok(CommittedHere::default());
        };
        let known = self.known.as_ref();
        let since = Since {
            log_bytes: Some(from),
            head: known.map_or(head, |known| known.head.as_deref()),
        };
        git::committed_here(&self.tree, &since, head)
    }

    fn log_bytes_before(&self, here: &[&NotedCall]) -> Option<usize> {
        let first = here
            .iter()
            .map(|call| call.heads_before.log_bytes.unwrap_or_default())
            .min()?;
        let last_looked = self.known.as_ref().and_then(|known| known.heads.log_bytes);
        Some(last_looked.map_or(first, |last| last.max(first)))
    }

    fn commits_by(
        &self,
        here: &[&NotedCall],
        heads: &Heads,
        written: &HashMap<String, String>,
    ) -> anyhow::Result<Vec<(Session, Made)>> {
        let Some(from) = self.log_bytes_before(here) else {
            return Ok(Vec::new());
        };
        let logged = from..heads.log_bytes.unwrap_or_default();
        let commits = git::commits_logged_in(&self.tree, &logged)?;
        let mut found = Vec::new();
        for (byte, moved) in commits {
            let could: Vec<&NotedCall> = here
                .iter()
                .filter(|call| call.only_files.is_none())
                .filter(|call| call.heads_before.log_bytes.unwrap_or_default() <= byte)
                .filter(|call| call.ran_in_the_second_of(moved.at))
                .copied()
                .collect();
            for (session, whose) in makers(&could, |call| call.asks_for_a_commit) {
                let made = Made {
                    id: moved.to.clone(),
                    at: moved.at,
                    whose,
                    written: written.get(&moved.to).cloned(),
                };
                found.push((session, made));
            }
        }
        Ok(found)
    }

    fn candidates(
        &self,
        here: &[&NotedCall],
        uncommitted: Vec<Listed>,
        committed: Vec<Listed>,
    ) -> BTreeMap<OsString, Candidate> {
        let mut candidates: BTreeMap<OsString, Candidate> = BTreeMap::new();
        for listed in uncommitted {
            candidates.insert(
                listed.path.into_os_string(),
                Candidate {
                    is_uncommitted: true,
                    is_new: listed.is_new,
                },
            );
        }
        for listed in committed {
            candidates
                .entry(listed.path.into_os_string())
                .or_default()
                .is_new |= listed.is_new;
        }
        let edited = here.iter().flat_map(|call| &call.only_files).flatten();
        let known = self.known.iter().flat_map(|known| &known.files);
        for path in edited.chain(known.map(|file| &file.path)) {
            if !candidates.contains_key(path.0.as_os_str()) {
                candidates.insert(path.0.clone().into_os_string(), Candidate::default());
            }
        }
        candidates
    }
}

fn is_as_it_was(was: Option<&KnownFile>, seen: Option<Seen>, sha256: Option<&str>) -> bool {
    let Some(KnownFile {
        seen: Some(then),
        sha256: Some(known),
        ..
    }) = was
    else {
        return false;
    };
    sha256 == Some(known.as_str()) && seen.is_some_and(|seen| seen.mode == then.mode)
}

fn is_a_known_folder(was: Option<&KnownFile>, there: Option<&Metadata>) -> bool {
    was.is_some_and(|was| was.seen.is_some()) && there.is_some_and(Metadata::is_dir)
}

impl Moved<'_> {
    fn when(
        &self,
        path: &Path,
        there: Option<&Metadata>,
        was: Option<&KnownFile>,
        candidate: &Candidate,
    ) -> anyhow::Result<Option<When>> {
        let Some(there) = there else {
            return self.gone_by(path);
        };
        let at = changed_at(there);
        let may_have_come_with_its_folder =
            candidate.is_new && at < self.since && was.is_none_or(|was| was.seen.is_none());
        if may_have_come_with_its_folder {
            return self.its_folder_came(path);
        }
        Ok(Some(When::At(at)))
    }

    fn gone_by(&self, path: &Path) -> anyhow::Result<Option<When>> {
        for folder in path.ancestors().skip(1) {
            if let Some(there) = look_at(&self.top.join(folder))? {
                let at = changed_at(&there);
                return Ok((at >= self.since).then_some(When::GoneBy(at)));
            }
        }
        Ok(None)
    }

    fn its_folder_came(&self, path: &Path) -> anyhow::Result<Option<When>> {
        let mut came = None;
        for folder in path.ancestors().skip(1) {
            if folder.as_os_str().is_empty() {
                break;
            }
            let there = look_at(&self.top.join(folder))?;
            let at = there.as_ref().map(changed_at);
            came = at
                .filter(|at| *at >= self.since)
                .into_iter()
                .chain(came)
                .min();
        }
        Ok(came.map(When::At))
    }
}

fn as_time(nanos: i64) -> anyhow::Result<Timestamp> {
    Timestamp::from_nanosecond(i128::from(nanos))
        .with_context(|| format!("{nanos} nanoseconds are no time"))
}
