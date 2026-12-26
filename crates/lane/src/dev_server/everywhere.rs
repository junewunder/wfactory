use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jobs::{Job, JobId, Jobs};
use machines::Machine;
use machines::job::State;
use os::{Memory, Os};
use serde::Serialize;

use super::{BEFORE_THE_RUN, DevServers, StoppedDevServer, TAGS_BEGIN_WITH, as_text, is_up, real};
use crate::git::{Git, ToolError};
use crate::how_it_goes::LastPrinted;
use crate::tree_asked::MARK_CHARS;
use crate::{DEFAULT_GIT_LIMIT, Error};

const BRANCHES: &str = "refs/heads/";

pub fn dev_server_of_tag(tag: &str) -> Option<&str> {
    let (server, rest) = tag.strip_prefix(TAGS_BEGIN_WITH)?.split_once('.')?;
    let (mark, run) = rest.split_once(BEFORE_THE_RUN)?;
    let is_a_mark = mark.len() == MARK_CHARS && mark.bytes().all(|byte| byte.is_ascii_hexdigit());
    (!server.is_empty() && is_a_mark && run.parse::<u64>().is_ok()).then_some(server)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningDevServer {
    pub server: String,
    pub checkout: PathBuf,
    pub job: Job,
}

impl RunningDevServer {
    pub fn all_on_record(jobs: &Jobs<'_>) -> Result<Vec<RunningDevServer>, jobs::Error> {
        let mut running: Vec<RunningDevServer> = jobs
            .tagged_from(TAGS_BEGIN_WITH)?
            .into_iter()
            .filter(|job| !job.state.is_final())
            .filter_map(|job| {
                Some(RunningDevServer {
                    server: dev_server_of_tag(job.tag.as_deref()?)?.to_owned(),
                    checkout: job.spec.dir.clone(),
                    job,
                })
            })
            .collect();
        running.sort_by(|a, b| (&a.checkout, &a.server).cmp(&(&b.checkout, &b.server)));
        Ok(running)
    }

    pub fn memory_in_use(&self, jobs: &Jobs<'_>, os: &dyn Os) -> Memory {
        match jobs.under_another_runner(&self.job) {
            Some(under) => Memory::Unknown {
                why: under.to_string(),
            },
            None => os.picked_now().unwrap_or(os).memory_held(&self.job.name),
        }
    }

    fn folder_is_missing(&self) -> bool {
        self.checkout.symlink_metadata().is_err_and(|error| {
            matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DevServerListed {
    pub server: String,
    pub checkout: PathBuf,
    pub this_checkout: bool,
    pub branch: Option<String>,
    pub job: JobId,
    #[serde(serialize_with = "as_text")]
    pub state: State,
    pub since: Timestamp,
    pub memory_in_use: Memory,
    pub log: PathBuf,
    pub log_last_grew: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_unread: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_followed: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitsForTheEnd {
    Yes,
    No,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "went", rename_all = "snake_case")]
pub enum HowItWent {
    Stopped,
    NotEndedYet,
    NotStopped { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StopAsked {
    pub server: String,
    pub checkout: PathBuf,
    pub job: JobId,
    #[serde(flatten)]
    pub how: HowItWent,
}

impl StopAsked {
    pub fn has_ended(&self) -> bool {
        self.how == HowItWent::Stopped
    }

    pub fn in_words(&self) -> String {
        let StopAsked {
            server,
            checkout,
            job,
            how,
        } = self;
        let which = format!(
            "the dev server {server} of {}, job {job}",
            checkout.display()
        );
        match how {
            HowItWent::Stopped => format!("stopped {which}"),
            HowItWent::NotEndedYet => format!("told {which}, to stop, and it has not ended yet"),
            HowItWent::NotStopped { why } => format!("did not stop {which}: {why}"),
        }
    }

    pub fn in_words_for_a_gone_checkout(&self) -> String {
        format!(
            "{}. Its checkout is gone: the folder is missing, and git lists no work tree there",
            self.in_words()
        )
    }
}

struct TreesGitLists {
    branches: BTreeMap<PathBuf, Option<String>>,
    names_the_main_checkout: bool,
}

impl TreesGitLists {
    fn read(checkout: &Path) -> Result<TreesGitLists, ToolError> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let listed = git.bytes(checkout, &["worktree", "list", "--porcelain", "-z"], None)?;
        let common = git.bytes(
            checkout,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            None,
        )?;
        let common = common.strip_suffix(b"\n").unwrap_or(&common);
        Ok(TreesGitLists::parse(
            &listed,
            Path::new(OsStr::from_bytes(common)),
        ))
    }

    fn parse(listed: &[u8], common_dir: &Path) -> TreesGitLists {
        let mut branches = BTreeMap::new();
        let mut names_the_main_checkout = true;
        let mut tree: Option<PathBuf> = None;
        for field in listed.split(|byte| *byte == 0) {
            if let Some(path) = field.strip_prefix(b"worktree ") {
                let path = PathBuf::from(OsStr::from_bytes(path));
                if branches.is_empty() {
                    names_the_main_checkout = real(&path) != real(common_dir);
                }
                branches.insert(real(&path), None);
                tree = Some(real(&path));
            } else if let (Some(branch), Some(tree)) = (field.strip_prefix(b"branch "), &tree) {
                let branch = String::from_utf8_lossy(branch);
                let branch = branch.strip_prefix(BRANCHES).unwrap_or(&branch).to_owned();
                branches.insert(tree.clone(), Some(branch));
            } else if field == b"bare" {
                names_the_main_checkout = true;
            }
        }
        TreesGitLists {
            branches,
            names_the_main_checkout,
        }
    }

    fn surely_leaves_out(&self, checkout: &Path) -> bool {
        self.names_the_main_checkout && !self.branches.contains_key(checkout)
    }
}

impl DevServers<'_> {
    pub fn list_of_every_checkout(&mut self) -> Result<Vec<DevServerListed>, Error> {
        let trees = TreesGitLists::read(self.checkout)?;
        let here = real(self.checkout);
        let running = self.running_everywhere()?;
        let now = self.clock.now();
        let os = self.os;
        let jobs = self.jobs();
        Ok(running
            .into_iter()
            .map(|running| {
                jobs.stop_following(running.job.id);
                let memory_in_use = running.memory_in_use(&jobs, os);
                let RunningDevServer {
                    server,
                    checkout,
                    job,
                } = running;
                let (log_last_grew, log_unread) = match LastPrinted::look(&job.spec.output, now) {
                    LastPrinted::Nothing => (None, None),
                    LastPrinted::At { at, .. } => (Some(at), None),
                    LastPrinted::Unread { why } => (None, Some(why)),
                };
                DevServerListed {
                    server,
                    this_checkout: checkout == here,
                    branch: trees.branches.get(&checkout).cloned().flatten(),
                    checkout,
                    job: job.id,
                    state: job.state,
                    since: job.launched_at,
                    memory_in_use,
                    log_last_grew,
                    log_unread,
                    not_followed: jobs
                        .under_another_runner(&job)
                        .map(|under| under.to_string()),
                    log: job.spec.output,
                }
            })
            .collect())
    }

    pub fn stop_in(&mut self, name: &str, checkout: &Path) -> Result<StoppedDevServer, Error> {
        let asked = real(&std::path::absolute(checkout).unwrap_or_else(|_| checkout.into()));
        let running = self.running_everywhere()?;
        let found = running
            .iter()
            .position(|running| running.server == name && running.checkout == asked);
        let Some(at) = found else {
            return Err(Error::NoDevServerRunsThere {
                name: name.to_owned(),
                checkout: asked,
                running: those_that_run(&running),
            });
        };
        let job = running[at].job.clone();
        let _entered = self.span("stop", name, &asked).entered();
        self.stop_the_run(name, &asked, job)
    }

    pub fn stop_all_but_this_checkouts(&mut self) -> Result<Vec<StopAsked>, Error> {
        let here = real(self.checkout);
        let mut others = self.running_everywhere()?;
        others.retain(|running| running.checkout != here);
        Ok(self.stop_each(
            others,
            |running| {
                format!(
                    "asked to stop every dev server but those of {}, so {} of {} too",
                    here.display(),
                    running.server,
                    running.checkout.display()
                )
            },
            WaitsForTheEnd::Yes,
        ))
    }

    pub fn stop_those_of_gone_checkouts(
        &mut self,
        waits: WaitsForTheEnd,
    ) -> Result<Vec<StopAsked>, Error> {
        let mut gone = RunningDevServer::all_on_record(&self.jobs())?;
        gone.retain(RunningDevServer::folder_is_missing);
        if gone.is_empty() {
            return Ok(Vec::new());
        }
        let trees = TreesGitLists::read(self.checkout)?;
        gone.retain(|running| trees.surely_leaves_out(&running.checkout));
        let mut gone = self.as_they_are_now(gone)?;
        gone.retain(|running| is_up(&running.job));
        let asked = self.stop_each(
            gone,
            |running| format!("its checkout {} is gone", running.checkout.display()),
            waits,
        );
        for stop in &asked {
            tracing::info!(
                name: "dev_server.checkout_gone",
                server = stop.server,
                checkout = %stop.checkout.display(),
                job = stop.job.0,
                says = stop.in_words(),
                "dev_server.checkout_gone"
            );
        }
        Ok(asked)
    }

    fn running_everywhere(&mut self) -> Result<Vec<RunningDevServer>, Error> {
        let on_record = RunningDevServer::all_on_record(&self.jobs())?;
        self.as_they_are_now(on_record)
    }

    fn as_they_are_now(
        &mut self,
        on_record: Vec<RunningDevServer>,
    ) -> Result<Vec<RunningDevServer>, Error> {
        let now = self.clock.now();
        let mut jobs = self.jobs();
        let mut running = Vec::new();
        for server in on_record {
            let job = jobs.observe(server.job.id, now)?;
            if !job.state.is_final() {
                running.push(RunningDevServer { job, ..server });
            }
        }
        Ok(running)
    }

    fn stop_each(
        &mut self,
        running: Vec<RunningDevServer>,
        note: impl Fn(&RunningDevServer) -> String,
        waits: WaitsForTheEnd,
    ) -> Vec<StopAsked> {
        let (now, actor) = (self.clock.now(), self.actor);
        let mut asked = Vec::new();
        for server in running {
            let span = self.span("stop", &server.server, &server.checkout);
            let _entered = span.enter();
            let after = self
                .jobs()
                .stop_within_reach(server.job.id, actor, &note(&server), now);
            asked.push((server, span.clone(), after));
        }
        asked
            .into_iter()
            .map(|(server, span, after)| {
                let _entered = span.enter();
                let after = after.map_err(Error::from).and_then(|after| match waits {
                    WaitsForTheEnd::Yes => self.once_ended(after.job),
                    WaitsForTheEnd::No => Ok(after.job),
                });
                StopAsked {
                    server: server.server,
                    checkout: server.checkout,
                    job: server.job.id,
                    how: match after {
                        Err(error) => HowItWent::NotStopped {
                            why: error.to_string(),
                        },
                        Ok(job) if job.state.is_final() => HowItWent::Stopped,
                        Ok(_) => HowItWent::NotEndedYet,
                    },
                }
            })
            .collect()
    }
}

fn those_that_run(running: &[RunningDevServer]) -> String {
    if running.is_empty() {
        return String::from("none runs in any checkout");
    }
    let each: Vec<String> = running
        .iter()
        .map(|running| format!("{} of {}", running.server, running.checkout.display()))
        .collect();
    format!("those that run are {}", each.join(", "))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{TreesGitLists, dev_server_of_tag};
    use crate::dev_server::tag_of_every_run;

    #[test]
    fn a_tag_names_its_server_and_a_tag_of_another_job_names_none() {
        let tag = format!("{}12", tag_of_every_run("web_api-2", Path::new("/a")));
        assert_eq!(dev_server_of_tag(&tag), Some("web_api-2"));
        for other in ["t1.a1.s3", "dev:web", "dev:web.short.r1", "dev:"] {
            assert_eq!(dev_server_of_tag(other), None, "{other}");
        }
    }

    #[test]
    fn no_checkout_is_gone_where_git_lists_its_store_in_place_of_the_main_checkout() {
        let gone = Path::new("/no/tree");
        let listed = b"worktree /no/store\0HEAD 1\0branch refs/heads/main\0\0worktree /no/b\0HEAD 1\0detached\0\0";
        let apart = TreesGitLists::parse(listed, Path::new("/no/store"));
        assert!(!apart.surely_leaves_out(gone));
        let beside = TreesGitLists::parse(listed, Path::new("/no/store/.git"));
        assert!(beside.surely_leaves_out(gone));
        assert!(!beside.surely_leaves_out(Path::new("/no/b")));
        assert_eq!(
            beside.branches[Path::new("/no/store")].as_deref(),
            Some("main")
        );
        let bare = b"worktree /no/bare\0bare\0\0worktree /no/b\0HEAD 1\0detached\0\0";
        assert!(TreesGitLists::parse(bare, Path::new("/no/bare")).surely_leaves_out(gone));
    }
}
