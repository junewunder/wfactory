use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use anyhow::Context;
use lane::{Gh, Remark, Remarks, remarks};
use serde::{Deserialize, Serialize};
use wf::{SignedDuration, Timestamp};

use crate::branch::a_push_from_here_replaced;
use crate::discussion::{Discussion, Who};
use crate::judged::LeftOut;
use crate::reading::Read;
use crate::verbs::show::read_and_judged;
use crate::waiting::things::{Thing, What, others_turns, things};

pub const LOOK_AGAIN: SignedDuration = SignedDuration::from_secs(60);
const CHECKS_START_WITHIN: SignedDuration = SignedDuration::from_secs(60);
const FOLDER: &str = "pull-request-looks";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Looked {
    pub at: Timestamp,
    pub look: i64,
    pub number: u64,
    pub url: String,
    pub title: Option<String>,
    pub head: String,
    pub head_since: Timestamp,
    pub branch: String,
    pub things: Vec<Thing>,
    pub awaited: Vec<String>,
    pub not_known: Vec<String>,
    pub left_out: LeftOut,
    pub remarks_left_out: usize,
}

pub enum Tried {
    Looked(Box<Looked>),
    SomeoneElseLooks,
    ShowsTheHeadBeforeAPush,
}

impl Looked {
    pub fn is_merged(&self) -> bool {
        self.things.iter().any(|thing| thing.what == What::Merged)
    }

    fn is_recent(&self, now: Timestamp) -> bool {
        self.at <= now && now.duration_since(self.at) < LOOK_AGAIN
    }
}

fn numbered(found: Vec<Thing>, before: Option<&Looked>, look: i64) -> Vec<Thing> {
    let known = before.map_or(&[][..], |before| before.things.as_slice());
    found
        .into_iter()
        .map(|thing| {
            let same = known.iter().find(|known| known.is_same(&thing));
            Thing {
                first_seen_in_look: same.map_or(look, |same| same.first_seen_in_look),
                ..thing
            }
        })
        .collect()
}

fn unsettled<'s>(read: &Read, said: &'s Remarks) -> Vec<&'s Remark> {
    let authors = said
        .heard
        .iter()
        .filter_map(|remark| remark.author.as_ref());
    let us: Vec<Who> = authors
        .filter(|author| author.login == read.signed_in)
        .map(Who::from)
        .chain(read.facts.author.as_ref().map(Who::from))
        .collect();
    let discussion = Discussion::of(said, &us);
    let heard = said.heard.iter();
    heard
        .filter(|remark| !discussion.has_settled(remark))
        .collect()
}

pub struct Looks<'a> {
    pub gh: &'a Gh,
    pub root: &'a Path,
    pub state_dir: &'a Path,
    pub number: u64,
}

impl Looks<'_> {
    fn file(&self) -> PathBuf {
        self.state_dir
            .join(FOLDER)
            .join(format!("{}.json", self.number))
    }

    fn last(&self) -> anyhow::Result<Option<Looked>> {
        let file = self.file();
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", file.display()));
            }
        };
        Ok(serde_json::from_str(&text).ok())
    }

    fn keep(&self, looked: &Looked) -> anyhow::Result<()> {
        let file = self.file();
        let partial = file.with_extension("partial");
        std::fs::write(&partial, serde_json::to_string(looked)?)
            .and_then(|()| std::fs::rename(&partial, &file))
            .with_context(|| format!("cannot write {}", file.display()))
    }

    fn look(&self, before: Option<&Looked>) -> anyhow::Result<Looked> {
        let (read, shown) = read_and_judged(self.gh, self.root, self.number)?;
        let said = remarks(self.gh, self.root, self.number)?;
        let now = self.gh.clock.now();
        let head = read.facts.head_ref_oid.clone();
        let of_this_head = before.filter(|before| before.head == head);
        let head_since = of_this_head.map_or(now, |before| before.head_since);
        let checks_had_time_to_start =
            !read.checks.items.is_empty() || now.duration_since(head_since) >= CHECKS_START_WITHIN;
        let look = before
            .map_or(0, |before| before.look.saturating_add(1))
            .max(now.as_second());
        let found = things(
            &read,
            &shown,
            &unsettled(&read, &said),
            checks_had_time_to_start,
        );
        let mut things = numbered(found, before, look);
        if read.is_open() && !shown.not_known.is_empty() {
            let unsure: Vec<Thing> = of_this_head
                .iter()
                .flat_map(|before| &before.things)
                .filter(|known| known.what.needs_all_known())
                .filter(|known| !things.iter().any(|thing| thing.is_same(known)))
                .map(|known| Thing {
                    not_confirmed_since: true,
                    ..known.clone()
                })
                .collect();
            things.extend(unsure);
        }
        let mut awaited = others_turns(&shown);
        if read.is_open() && !checks_had_time_to_start {
            awaited.push(String::from(
                "- a check: none has started yet on the newest commit",
            ));
        }
        Ok(Looked {
            at: now,
            look,
            number: self.number,
            url: shown.url,
            title: shown.title,
            head,
            head_since,
            branch: read.facts.head_ref_name,
            things,
            awaited,
            not_known: shown.not_known,
            left_out: shown.left_out,
            remarks_left_out: said.left_out.len(),
        })
    }

    fn is_replaced(&self, looked: &Looked) -> anyhow::Result<bool> {
        let now = self.gh.clock.now();
        a_push_from_here_replaced(self.root, &looked.branch, &looked.head, now)
    }

    fn recent(&self) -> anyhow::Result<Option<Looked>> {
        let now = self.gh.clock.now();
        match self.last()?.filter(|last| last.is_recent(now)) {
            Some(last) if !self.is_replaced(&last)? => Ok(Some(last)),
            _ => Ok(None),
        }
    }

    pub fn latest(&self) -> anyhow::Result<Tried> {
        if let Some(recent) = self.recent()? {
            return Ok(Tried::Looked(Box::new(recent)));
        }
        let folder = self.state_dir.join(FOLDER);
        std::fs::create_dir_all(&folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
        let lock = self.file().with_extension("lock");
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock)
            .with_context(|| format!("cannot open {}", lock.display()))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(Tried::SomeoneElseLooks),
            Err(TryLockError::Error(error)) => {
                return Err(error).context("cannot lock the looks at the pull request");
            }
        }
        let tried = self.look_under_the_lock();
        lock.unlock()
            .context("cannot unlock the looks at the pull request")?;
        tried
    }

    fn look_under_the_lock(&self) -> anyhow::Result<Tried> {
        if let Some(recent) = self.recent()? {
            return Ok(Tried::Looked(Box::new(recent)));
        }
        let looked = self.look(self.last()?.as_ref())?;
        if self.is_replaced(&looked)? {
            return Ok(Tried::ShowsTheHeadBeforeAPush);
        }
        self.keep(&looked)?;
        Ok(Tried::Looked(Box::new(looked)))
    }
}
