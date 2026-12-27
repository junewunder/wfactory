use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::Path;

use lane::issue_comments::Comment;
use machines::Machine;
use machines::owner_view::State;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use wf::Timestamp;
use wf::anyhow::{self, Context};

use crate::listing::{read_if_kept, write_whole};
use crate::work::opened;
use crate::{DigestTarget, FreeText, Places};

const REPLIES: &str = "goals-replies.json";
const NOTES: &str = "goals-reply-notes.json";

#[derive(Serialize, Deserialize)]
struct Thread {
    issue: String,
    replies: Vec<Reply>,
}

#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub author: Option<String>,
    pub at: Timestamp,
    pub first_line: FreeText,
    pub url: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Note {
    Dismissed {
        at: Timestamp,
    },
    AlreadySeen {
        at: Timestamp,
        transitions: BTreeSet<i64>,
    },
}

fn notes(state_dir: &Path) -> anyhow::Result<BTreeMap<String, Note>> {
    let path = state_dir.join(NOTES);
    let Some(bytes) = read_if_kept(&path)? else {
        return Ok(BTreeMap::new());
    };
    serde_json::from_slice(&bytes).with_context(|| format!("cannot read {}", path.display()))
}

impl Note {
    #[tracing::instrument(skip_all, fields(url))]
    pub(crate) fn keep(self, state_dir: &Path, url: &str) -> anyhow::Result<()> {
        let path = state_dir.join(NOTES);
        let lock = File::create(path.with_extension("lock"))?;
        lock.lock()?;
        let mut kept = notes(state_dir)?;
        match (kept.get_mut(url), self) {
            (
                Some(Self::AlreadySeen { transitions, .. }),
                Self::AlreadySeen {
                    transitions: more, ..
                },
            ) => {
                transitions.extend(more);
            }
            (Some(_), Self::Dismissed { .. }) => {
                anyhow::bail!("digest reply at {url} already recorded: check goals replies");
            }
            (_, note) => {
                kept.insert(url.to_owned(), note);
            }
        }
        write_whole(&path, &serde_json::to_string(&kept)?)
            .with_context(|| format!("cannot write {}", path.display()))?;
        tracing::info!(name: "goals.reply_noted", url, "goals.reply_noted");
        Ok(())
    }
}

impl Reply {
    pub(crate) fn keep(
        target: &DigestTarget,
        state_dir: &Path,
        root: &Path,
        after: &[Comment],
    ) -> anyhow::Result<()> {
        let places = Places::of(state_dir, Some(root))?;
        let thread = Thread {
            issue: target.url(),
            replies: after
                .iter()
                .filter(|comment| !comment.carries_factory_mark())
                .map(|comment| Reply {
                    author: comment.author_login(),
                    at: comment.created_at,
                    first_line: FreeText::of(&comment.body, &places),
                    url: comment.url.clone(),
                })
                .collect(),
        };
        let path = state_dir.join(REPLIES);
        write_whole(&path, &serde_json::to_string(&thread)?)
            .with_context(|| format!("cannot write {}", path.display()))?;
        tracing::info!(name: "goals.replies_read", issue = thread.issue, replies = thread.replies.len(), "goals.replies_read");
        Ok(())
    }

    fn kept(state_dir: &Path) -> anyhow::Result<Vec<Reply>> {
        let Some(target) = DigestTarget::kept(state_dir)? else {
            return Ok(Vec::new());
        };
        let path = state_dir.join(REPLIES);
        let Some(bytes) = read_if_kept(&path)? else {
            return Ok(Vec::new());
        };
        let thread: Thread = serde_json::from_slice(&bytes)
            .with_context(|| format!("cannot read {}: post the digest again", path.display()))?;
        if thread.issue != target.url() {
            return Ok(Vec::new());
        }
        Ok(thread.replies)
    }

    pub(crate) fn waiting(state_dir: &Path, conn: &Connection) -> anyhow::Result<Vec<Reply>> {
        let mut replies = Self::kept(state_dir)?;
        if replies.is_empty() {
            return Ok(replies);
        }
        let mut recorded = conn
            .prepare(
                "SELECT json_extract(detail, '$.reply') FROM transition
             WHERE machine = ?1 AND json_type(detail, '$.reply') = 'text'",
            )?
            .query_map([State::NAME], |row| row.get::<_, String>(0))?
            .collect::<Result<BTreeSet<_>, _>>()?;
        recorded.extend(notes(state_dir)?.into_keys());
        replies.retain(|reply| !recorded.contains(&reply.url));
        Ok(replies)
    }

    pub fn unrecorded(state_dir: &Path) -> anyhow::Result<Vec<Reply>> {
        Self::waiting(state_dir, opened(state_dir)?.sql()?)
    }

    pub(crate) fn check(state_dir: &Path, url: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            Self::kept(state_dir)?.iter().any(|reply| reply.url == url),
            "no digest reply at {url} on the configured issue: use a URL from goals replies"
        );
        Ok(())
    }

    pub fn dismiss(state_dir: &Path, url: &str, at: Timestamp) -> anyhow::Result<()> {
        anyhow::ensure!(
            Self::unrecorded(state_dir)?
                .iter()
                .any(|reply| reply.url == url),
            "no unrecorded digest reply at {url}: use a URL from goals replies"
        );
        Note::Dismissed { at }.keep(state_dir, url)
    }

    pub fn words(&self) -> String {
        let author = self.author.as_deref().unwrap_or("unknown author");
        format!(
            "{author} at {}  {}\n  {}",
            self.at, self.first_line, self.url
        )
    }
}
