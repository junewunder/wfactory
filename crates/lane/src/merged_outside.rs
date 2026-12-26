use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::thread::JoinHandle;

use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use store::Store;
use tracker::{SetAsideOpened, Tracker, UnitId};

use crate::git::{Tool, failed_running};
use crate::pull_request::Oid;
use crate::{Clock, Error, Gh, Repo, Stopwatch};

pub const LOOKS_FOR_MERGES_EVERY: SignedDuration = SignedDuration::from_mins(5);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stands {
    state: String,
    base_ref_name: String,
    merged_at: Option<Timestamp>,
    merge_commit: Option<Oid>,
}

impl Stands {
    fn finishes(&self, seen: &SetAsideOpened, branch: &str) -> Option<&str> {
        let sent_back_since = match (self.merged_at, seen.sent_back_at) {
            (Some(merged), Some(sent_back)) => sent_back >= merged,
            _ => false,
        };
        if self.state != "MERGED" || self.base_ref_name != branch || sent_back_since {
            return None;
        }
        self.merge_commit.as_ref().map(|commit| commit.oid.as_str())
    }
}

#[derive(Deserialize)]
struct Answered {
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    repository: BTreeMap<String, Option<Stands>>,
}

fn alias(number: u64) -> String {
    format!("p{number}")
}

fn ask(gh: &Gh, repo: &Repo, numbers: &BTreeSet<u64>) -> Result<Data, Error> {
    let fields: String = numbers
        .iter()
        .map(|number| {
            format!(
                "{}:pullRequest(number:{number}){{state baseRefName mergedAt mergeCommit{{oid}}}} ",
                alias(*number)
            )
        })
        .collect();
    let query = format!(
        "query=query MergedPullRequests($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{fields}}}}}"
    );
    let args = [
        "api",
        "graphql",
        "-f",
        &query,
        "-F",
        "owner={owner}",
        "-F",
        "name={repo}",
    ];
    let gh = gh.impatient().asking_about("pr", numbers);
    let ran = gh.ran(&repo.root, &args)?;
    match serde_json::from_str::<Answered>(&ran.stdout) {
        Ok(answered) => Ok(answered.data),
        Err(_) if ran.code != Some(0) => {
            Err(failed_running(Tool::gh(&gh.program), &repo.root, &args, &ran).into())
        }
        Err(error) => Err(Error::GhAnswer {
            asked: String::from("api graphql MergedPullRequests"),
            answer: gh.answer_in_an_error(&ran.stdout),
            why: error.to_string(),
        }),
    }
}

pub fn settle_merged(
    store: &mut Store,
    gh: &Gh,
    repo: &Repo,
    clock: &dyn Clock,
) -> Result<Vec<UnitId>, Error> {
    let set_aside = tracker::set_aside_opened(store.sql()?)?;
    if set_aside.is_empty() {
        return Ok(Vec::new());
    }
    let numbers = set_aside.iter().map(|seen| seen.pull_request).collect();
    let answered = ask(gh, repo, &numbers)?;
    let mut settled = Vec::new();
    for seen in &set_aside {
        let _span = tracing::info_span!(
            "merged_outside",
            unit = seen.unit.0,
            attempt = seen.attempt,
            pull_request = seen.pull_request
        )
        .entered();
        let Some(Some(stands)) = answered.repository.get(&alias(seen.pull_request)) else {
            tracing::warn!(name: "merged_outside.unknown", "merged_outside.unknown");
            continue;
        };
        let Some(commit) = stands.finishes(seen, &repo.branch) else {
            continue;
        };
        match Tracker::new(store).settle_merged(seen, commit, clock.now())? {
            Some(unit) => {
                crate::pull_request::close_original(
                    store,
                    &unit,
                    gh,
                    repo,
                    commit,
                    Some(seen.pull_request),
                );
                settled.push(unit.id);
            }
            None => tracing::info!(name: "merged_outside.moved_on", "merged_outside.moved_on"),
        }
    }
    Ok(settled)
}

type Look = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

pub(crate) struct MergeLooks {
    look: Look,
    last: Option<Stopwatch>,
    looking: Option<JoinHandle<()>>,
}

impl MergeLooks {
    pub(crate) fn new(look: impl Fn() -> Result<(), String> + Send + Sync + 'static) -> MergeLooks {
        MergeLooks {
            look: Arc::new(look),
            last: None,
            looking: None,
        }
    }

    pub(crate) fn look_when_due(&mut self, clock: &dyn Clock) {
        let due = self
            .last
            .is_none_or(|last| last.elapsed(clock) >= LOOKS_FOR_MERGES_EVERY);
        if !due || self.looking.as_ref().is_some_and(|it| !it.is_finished()) {
            return;
        }
        self.last = Some(Stopwatch::start(clock));
        let look = self.look.clone();
        self.looking = Some(std::thread::spawn(move || {
            if let Err(why) = look() {
                tracing::warn!(name: "keeper.merges_unread", why, "keeper.merges_unread");
            }
        }));
    }
}
