use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use lane::{Gh, ToolError};
use serde::{Deserialize, Serialize};
use wf::Timestamp;

use crate::failed::here::OnThisCommit;
use crate::reading::{Account, Nodes, OfRepository, asked};
use crate::text::one_line;

const FOLDER: &str = "pull-request-reruns";
const REFUSED: &str = "HTTP 4";
const NOT_PERMITTED: [&str; 3] = [
    "Must have admin rights",
    "Resource not accessible",
    "HTTP 404",
];
const MAY_RERUN: [&str; 3] = ["WRITE", "MAINTAIN", "ADMIN"];
const WHO_MAY: &str = "query=query WhoMayRerun($owner:String!,$name:String!){\
    viewer{login} repository(owner:$owner,name:$name){nameWithOwner viewerPermission owner{__typename login} \
    pullRequests(states:MERGED,last:30){nodes{mergedBy{__typename login}}}}}";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlierRerun {
    pub at: Timestamp,
    pub url: Option<String>,
}

impl EarlierRerun {
    fn first_of(one: Option<EarlierRerun>, other: Option<EarlierRerun>) -> Option<EarlierRerun> {
        one.into_iter().chain(other).min_by_key(|rerun| rerun.at)
    }

    pub fn human(&self) -> String {
        let url = self.url.as_ref().map(|url| format!(". {url}"));
        format!(
            "This commit got its rerun at {}{}",
            self.at,
            url.unwrap_or_default()
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotStarted {
    pub url: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "rerun", rename_all = "snake_case")]
pub enum Rerun {
    Asked {
        at: Timestamp,
        runs: Vec<String>,
        not_started: Vec<NotStarted>,
    },
    HadItsRerun {
        at: Timestamp,
        url: Option<String>,
    },
    NotPermitted {
        why: String,
        who_can: String,
    },
    NotPossible {
        why: String,
    },
}

impl Rerun {
    fn not_possible(why: impl Into<String>) -> Rerun {
        Rerun::NotPossible { why: why.into() }
    }

    pub fn human(&self) -> String {
        match self {
            Rerun::Asked {
                at,
                runs,
                not_started,
            } => {
                let mut said = match runs.is_empty() {
                    true => format!(
                        "Asked GitHub at {at} to start the failed jobs once more, which counts as the one rerun this commit gets"
                    ),
                    false => format!(
                        "Started the failed jobs once more at {at}, the one rerun this commit gets: {}",
                        runs.join(", ")
                    ),
                };
                for run in not_started {
                    said.push_str(&format!(
                        "\nNot known to have started: {}: {}",
                        run.url, run.why
                    ));
                }
                said
            }
            Rerun::HadItsRerun { at, url } => {
                let url = url.as_ref().map(|url| format!(" ({url})"));
                format!(
                    "Nothing was started again: this commit had its one rerun at {at}{}",
                    url.unwrap_or_default()
                )
            }
            Rerun::NotPermitted { why, who_can } => {
                format!("Nothing was started again: {why}. Who can: {who_can}")
            }
            Rerun::NotPossible { why } => format!("Nothing was started again: {why}"),
        }
    }
}

#[derive(Deserialize)]
struct Viewer {
    login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MergedOne {
    merged_by: Option<Account>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Permissions {
    name_with_owner: String,
    viewer_permission: Option<String>,
    owner: Account,
    pull_requests: Nodes<MergedOne>,
}

struct WhoMay {
    viewer: Viewer,
    repository: Permissions,
}

#[derive(Deserialize)]
struct Answer {
    viewer: Viewer,
    #[serde(flatten)]
    of: OfRepository<Permissions>,
}

impl WhoMay {
    fn read(gh: &Gh, root: &Path) -> anyhow::Result<WhoMay> {
        let Answer { viewer, of } = asked(gh, root, WHO_MAY, &[], &[])?;
        Ok(WhoMay {
            viewer,
            repository: of.repository,
        })
    }

    fn may(&self) -> bool {
        let has = self.repository.viewer_permission.as_deref();
        has.is_some_and(|has| MAY_RERUN.contains(&has))
    }

    fn not_permitted(&self, githubs_words: Option<&str>) -> Rerun {
        let repository = &self.repository;
        let has = match &repository.viewer_permission {
            Some(has) => has.to_lowercase(),
            None => String::from("no"),
        };
        let said = githubs_words.map(|words| format!(" (GitHub says: {words})"));
        let mut merged: Vec<&str> = repository
            .pull_requests
            .nodes
            .iter()
            .flatten()
            .filter_map(|one| one.merged_by.as_ref())
            .filter(|by| !by.is_an_app())
            .map(|by| by.login.as_str())
            .filter(|login| *login != self.viewer.login && *login != repository.owner.login)
            .collect();
        merged.sort_unstable();
        merged.dedup();
        let such_as = match merged.is_empty() {
            true => String::new(),
            false => format!(
                ", such as those who merged pull requests here lately: {}",
                merged.join(", ")
            ),
        };
        let owner = match repository.owner.is_an_organization() {
            true => format!("an owner of the organization {}", repository.owner.login),
            false => format!("the owner {}", repository.owner.login),
        };
        Rerun::NotPermitted {
            why: format!(
                "the sign-in of {} may not start checks again in {}, where it has {has} access{}",
                self.viewer.login,
                repository.name_with_owner,
                said.unwrap_or_default()
            ),
            who_can: format!(
                "{owner}, or anyone else with write access and a sign-in that may write to Actions{such_as}"
            ),
        }
    }
}

struct Kept {
    file: PathBuf,
}

impl Kept {
    fn of(state_dir: &Path, head: &str) -> Kept {
        Kept {
            file: state_dir.join(FOLDER).join(format!("{head}.json")),
        }
    }

    fn read(&self) -> anyhow::Result<Option<EarlierRerun>> {
        let text = match std::fs::read_to_string(&self.file) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", self.file.display()));
            }
        };
        let kept = serde_json::from_str(&text).with_context(|| {
            format!(
                "{} should hold the time of a rerun and does not",
                self.file.display()
            )
        })?;
        Ok(Some(kept))
    }

    fn write(&self, rerun: &EarlierRerun) -> anyhow::Result<()> {
        let partial = self.file.with_extension("partial");
        std::fs::write(&partial, serde_json::to_string(rerun)?)
            .and_then(|()| std::fs::rename(&partial, &self.file))
            .with_context(|| format!("cannot write {}", self.file.display()))
    }

    fn remove(&self) -> anyhow::Result<()> {
        std::fs::remove_file(&self.file)
            .with_context(|| format!("cannot remove {}", self.file.display()))
    }

    fn lock(&self) -> anyhow::Result<Option<File>> {
        let folder = self.file.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
        let lock = self.file.with_extension("lock");
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock)
            .with_context(|| format!("cannot open {}", lock.display()))?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(lock)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => {
                Err(error).context("cannot lock the rerun of this commit")
            }
        }
    }
}

pub struct Reruns<'a> {
    pub gh: &'a Gh,
    pub root: &'a Path,
    pub state_dir: &'a Path,
    pub number: u64,
    pub head: &'a str,
}

fn was_refused(error: &ToolError) -> bool {
    match error {
        ToolError::Failed { stderr, .. } => stderr.contains(REFUSED),
        ToolError::SignIn { .. }
        | ToolError::RateLimited { .. }
        | ToolError::Spawn { .. }
        | ToolError::UnclearTrees(_) => true,
        ToolError::TimedOut { .. } => false,
    }
}

fn githubs_words(error: &ToolError) -> String {
    match error {
        ToolError::Failed { stderr, .. } => one_line(stderr),
        other => one_line(&other.to_string()),
    }
}

impl Reruns<'_> {
    pub fn earlier(&self, known: Option<&OnThisCommit>) -> anyhow::Result<Option<EarlierRerun>> {
        let kept = Kept::of(self.state_dir, self.head).read()?;
        let at_github = known.and_then(|known| known.earlier_rerun.clone());
        Ok(EarlierRerun::first_of(at_github, kept))
    }

    pub fn start(
        &self,
        known: &anyhow::Result<OnThisCommit>,
        failed: &[u64],
    ) -> anyhow::Result<Rerun> {
        let known = match known {
            Ok(known) => known,
            Err(error) => {
                return Ok(Rerun::not_possible(format!(
                    "whether this commit had its rerun could not be read: {}",
                    one_line(&format!("{error:#}"))
                )));
            }
        };
        let kept = Kept::of(self.state_dir, self.head);
        let Some(lock) = kept.lock()? else {
            return Ok(Rerun::not_possible(
                "another session is starting them right now",
            ));
        };
        let ended = self.start_under_the_lock(known, failed, &kept);
        lock.unlock()
            .context("cannot unlock the rerun of this commit")?;
        ended
    }

    fn start_under_the_lock(
        &self,
        known: &OnThisCommit,
        failed: &[u64],
        kept: &Kept,
    ) -> anyhow::Result<Rerun> {
        if let Some(EarlierRerun { at, url }) = self.earlier(Some(known))? {
            return Ok(Rerun::HadItsRerun { at, url });
        }
        let runs: Vec<_> = known
            .runs
            .iter()
            .filter(|run| failed.contains(&run.id))
            .collect();
        if runs.is_empty() {
            return Ok(Rerun::not_possible(
                "no check that failed last on this commit is a job of GitHub Actions, and wf can start no others",
            ));
        }
        if let Some(going) = runs.iter().find(|run| !run.has_ended()) {
            return Ok(Rerun::not_possible(format!(
                "GitHub starts failed jobs again only once their whole run has ended, and this one has not, so ask again then: {}",
                going.html_url
            )));
        }
        let who = WhoMay::read(self.gh, self.root)?;
        if !who.may() {
            return Ok(who.not_permitted(None));
        }
        let at = self.gh.clock.now();
        kept.write(&EarlierRerun {
            at,
            url: runs.first().map(|run| run.html_url.clone()),
        })?;
        let mut started = Vec::new();
        let mut not_started = Vec::new();
        let mut refused = Vec::new();
        for run in runs {
            let path = format!(
                "repos/{{owner}}/{{repo}}/actions/runs/{}/rerun-failed-jobs",
                run.id
            );
            match self.gh.run(self.root, &["api", "-X", "POST", &path]) {
                Ok(_) => started.push(run.html_url.clone()),
                Err(error) => {
                    let words = githubs_words(&error);
                    let why = match was_refused(&error) {
                        true => {
                            refused.push(words.clone());
                            words
                        }
                        false => format!("GitHub gave no clear answer, so it may run: {words}"),
                    };
                    not_started.push(NotStarted {
                        url: run.html_url.clone(),
                        why,
                    });
                }
            }
        }
        if started.is_empty() && refused.len() == not_started.len() {
            kept.remove()?;
            let words = refused.join("; ");
            let is_forbidden = NOT_PERMITTED.iter().any(|said| words.contains(said));
            return Ok(match is_forbidden {
                true => who.not_permitted(Some(&words)),
                false => Rerun::not_possible(format!("GitHub refused: {words}")),
            });
        }
        tracing::info!(
            name: "pull_request.failed_jobs_started_again",
            number = self.number,
            commit = self.head,
            runs = started.len(),
            "pull_request.failed_jobs_started_again"
        );
        Ok(Rerun::Asked {
            at,
            runs: started,
            not_started,
        })
    }
}
