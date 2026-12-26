use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wf::first_look::WorkTree;

use crate::calls::NotedCall;
use crate::kept::Locked;
use crate::note::{Made, Session, Whose};
use crate::whose::among;

const LOG_OF_THE_STASH: &str = "logs/refs/stash";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StashesBefore {
    repository: String,
    ids: Vec<String>,
}

fn known_file(repository: &str) -> String {
    format!("stashes/{:x}.json", Sha256::digest(repository))
}

fn there_now(repository: &str) -> anyhow::Result<Vec<String>> {
    let path = Path::new(repository).join(LOG_OF_THE_STASH);
    let log = match std::fs::read(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        read => read.with_context(|| format!("cannot read {}", path.display()))?,
    };
    Ok(String::from_utf8_lossy(&log)
        .lines()
        .filter_map(|line| line.split(' ').nth(1).map(str::to_owned))
        .collect())
}

impl StashesBefore {
    pub fn now(tree: &WorkTree) -> anyhow::Result<StashesBefore> {
        Ok(StashesBefore {
            repository: tree.repository.clone(),
            ids: there_now(&tree.repository)?,
        })
    }

    pub fn at_the_last_look(
        locked: &Locked<'_>,
        tree: &WorkTree,
    ) -> anyhow::Result<Option<StashesBefore>> {
        let known = locked.read(&known_file(&tree.repository))?;
        Ok(known.map(|ids| StashesBefore {
            repository: tree.repository.clone(),
            ids,
        }))
    }
}

impl NotedCall {
    fn may_have_made(&self, repository: &str, stash: &str) -> bool {
        self.stashes_before.as_ref().is_some_and(|then| {
            then.repository == repository && !then.ids.iter().any(|id| id == stash)
        })
    }
}

fn made_at(tree: &WorkTree, stashes: &[&str]) -> anyhow::Result<BTreeMap<String, Timestamp>> {
    let mut asked = vec!["log", "--no-walk", "--ignore-missing", "--format=%H %ct"];
    asked.extend(stashes);
    asked.push("--");
    let answer = tree.git(&asked, None, None)?;
    Ok(String::from_utf8_lossy(&answer)
        .lines()
        .filter_map(|line| {
            let (id, second) = line.split_once(' ')?;
            let at = Timestamp::from_second(second.parse().ok()?).ok()?;
            Some((id.to_owned(), at))
        })
        .collect())
}

pub fn made_since_the_last_look(
    locked: &Locked<'_>,
    tree: &WorkTree,
    calls: &[NotedCall],
) -> anyhow::Result<Vec<(Session, Made)>> {
    let file = known_file(&tree.repository);
    let known: Option<Vec<String>> = locked.read(&file)?;
    let now = there_now(&tree.repository)?;
    if known.as_ref() == Some(&now) {
        return Ok(Vec::new());
    }
    let known = known.unwrap_or_default();
    let new: Vec<&str> = now
        .iter()
        .filter(|id| !known.contains(id))
        .map(String::as_str)
        .filter(|id| {
            calls
                .iter()
                .any(|call| call.may_have_made(&tree.repository, id))
        })
        .collect();
    let mut found = Vec::new();
    if !new.is_empty() {
        for (id, at) in made_at(tree, &new)? {
            let could: Vec<&NotedCall> = calls
                .iter()
                .filter(|call| call.may_have_made(&tree.repository, &id))
                .filter(|call| call.ran_in_the_second_of(at))
                .collect();
            for (session, whose) in makers(&could) {
                let id = id.clone();
                found.push((session, Made { id, at, whose }));
            }
        }
    }
    locked.write(&file, &now)?;
    Ok(found)
}

fn makers(could: &[&NotedCall]) -> Vec<(Session, Whose)> {
    let some_ask_for_one = could.iter().any(|call| call.puts_a_stash);
    among(
        could
            .iter()
            .filter(|call| call.puts_a_stash || !some_ask_for_one)
            .map(|call| (&call.session, call.state.surely_ran())),
    )
}
