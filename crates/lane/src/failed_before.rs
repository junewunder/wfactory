use std::io::{BufRead, BufReader, ErrorKind};
use std::path::{Path, PathBuf};

use failures::{Before, Results, Told};
use jiff::{SignedDuration, Timestamp};
use jobs::{JobId, NoRoom, load_job};
use rusqlite::params;
use serde_json::json;
use store::Store;

use crate::already_passed::{OnFiles, VerdictsOnFiles};
use crate::asked_review::ReviewReader;
use crate::check::{Judged, RunCheck};
use crate::command::Run;
use crate::early_failure::AnswersAt;
use crate::files_copy::{CopiedFor, CopyAsk, CopyOf, CopyStart, FilesCopies};
use crate::files_here::{a_commit_can_hold, git_tree_of};
use crate::finished_check::FinishedCheck;
use crate::git::Git;
use crate::needed_checks::OnTheseFiles;
use crate::owner::{OwnerJobTag, OwnerScope};
use crate::owner_check::{AskedFiles, OwnerChecks, RanOn};
use crate::session_jobs::{JobNow, follow_job};
use crate::tools::{Budget, CheckRunner, FAILED_BEFORE_TOOL, Unanswered};
use crate::{DEFAULT_GIT_LIMIT, Error, Repo};

const NAMES_SHOWN: usize = 20;
const NAME_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeforeAsk {
    pub check: String,
    pub wait: SignedDuration,
    pub restart: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedBefore {
    pub check: String,
    pub commit: String,
    pub before: BeforeTheChange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeforeTheChange {
    NoVerdictKept,
    NothingChanged,
    NothingToCompare(NotRead),
    Ran {
        passed: bool,
        job: Option<JobId>,
        output: Option<PathBuf>,
        told: Result<Vec<(String, Told)>, Unread>,
        files_changed_since: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotRead {
    NotKeptWhole,
    NoNames,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    WithTheChange(NotRead),
    BeforeTheChange(NotRead),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeforeRun {
    Told(FailedBefore),
    NothingFailed {
        check: String,
    },
    Running {
        check: String,
        commit: String,
        job: JobId,
        since: Timestamp,
        ran: SignedDuration,
        time_limit: SignedDuration,
        output: PathBuf,
    },
    WaitingForRoom {
        check: String,
        no_room: Box<NoRoom>,
    },
    CouldNotTell {
        check: String,
        commit: String,
        why: String,
    },
}

struct Start {
    commit: String,
    tree: String,
}

struct FailedRun {
    output: PathBuf,
    on: Option<String>,
    files_changed_since: bool,
}

struct RanBefore {
    passed: bool,
    job: Option<JobId>,
    output: Option<PathBuf>,
}

fn results_in(output: &Path) -> Result<Result<Results, NotRead>, Error> {
    let io = |source| Error::Io {
        what: "read",
        path: output.to_path_buf(),
        source,
    };
    let mut file = match std::fs::File::open(output) {
        Ok(file) => BufReader::new(file),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(Err(NotRead::NotKeptWhole));
        }
        Err(error) => return Err(io(error)),
    };
    let beginning = String::from_utf8_lossy(file.fill_buf().map_err(io)?).into_owned();
    if beginning.lines().next().is_some_and(jobs::is_cut_note) {
        return Ok(Err(NotRead::NotKeptWhole));
    }
    Ok(match failures::results(file).map_err(io)? {
        Some(results) if !results.failed.is_empty() => Ok(results),
        _ => Err(NotRead::NoNames),
    })
}

fn compared(
    now: Result<Results, NotRead>,
    before: &RanBefore,
) -> Result<Result<Vec<(String, Told)>, Unread>, Error> {
    let now = match now {
        Ok(now) => now,
        Err(not_read) => return Ok(Err(Unread::WithTheChange(not_read))),
    };
    let then;
    let before = if before.passed {
        Before::Passed
    } else {
        let read = match &before.output {
            Some(output) => results_in(output)?,
            None => Err(NotRead::NotKeptWhole),
        };
        then = match read {
            Ok(then) => then,
            Err(not_read) => return Ok(Err(Unread::BeforeTheChange(not_read))),
        };
        Before::Failed(&then)
    };
    Ok(Ok(now
        .told_beside(before)
        .into_iter()
        .map(|(name, told)| (name.to_owned(), told))
        .collect()))
}

impl NotRead {
    fn of(self, whose: &str) -> String {
        match self {
            NotRead::NotKeptWhole => format!("the output of {whose} is no longer kept whole"),
            NotRead::NoNames => {
                format!("no names of failures could be read from the output of {whose}")
            }
        }
    }
}

impl Unread {
    fn in_words(self, check: &str, directory: Option<&Path>) -> String {
        let (why, what_helps) = match self {
            Unread::WithTheChange(not_read) => (
                not_read.of("the run with the change"),
                match not_read {
                    NotRead::NotKeptWhole => format!(
                        "Call {} to run it on this checkout again, and then the tool {}.",
                        named_call("run_check", check, directory),
                        call_with(check, directory)
                    ),
                    NotRead::NoNames => String::from(
                        "Running it at that commit would not help: read in the output of the run with the change what failed.",
                    ),
                },
            ),
            Unread::BeforeTheChange(not_read) => (
                not_read.of("the run before it"),
                format!(
                    "To run it at that commit again, call the tool {} and restart.",
                    call_with(check, directory)
                ),
            ),
        };
        format!("Could not tell which failures were there before the change: {why}. {what_helps}")
    }
}

fn named_call(tool: &str, check: &str, directory: Option<&Path>) -> String {
    let directory = directory.map_or_else(String::new, |tree| {
        format!(" and directory {}", tree.display())
    });
    format!("{tool} with check {check}{directory}")
}

fn call_with(check: &str, directory: Option<&Path>) -> String {
    named_call(FAILED_BEFORE_TOOL, check, directory)
}

impl FailedBefore {
    pub fn in_words(&self, directory: Option<&Path>) -> String {
        let FailedBefore { check, commit, .. } = self;
        let at = format!("commit {commit}, where this branch left the default branch");
        let ask = call_with(check, directory);
        match &self.before {
            BeforeTheChange::NoVerdictKept => format!(
                "Whether this was there before the change is not known: no verdict of {check} is kept for {at}. To find out, call the tool {ask}: it runs the check at that commit in a work tree of its own, and leaves this checkout, its index and its stash as they are."
            ),
            BeforeTheChange::NothingChanged => format!(
                "The files {check} failed on are exactly those of {at}, so no change git sees caused it. A file git ignores, or something outside this checkout, still may have."
            ),
            BeforeTheChange::NothingToCompare(not_read) => format!(
                "{} Nothing was run at {at}. The check is still failed.",
                Unread::WithTheChange(*not_read).in_words(check, directory)
            ),
            BeforeTheChange::Ran {
                passed,
                job,
                output,
                told,
                files_changed_since,
            } => {
                let ended = match passed {
                    true => "passed",
                    false => "failed too",
                };
                let job = job.map_or_else(String::new, |job| format!(", as job {job}"));
                let output = output.as_ref().map_or_else(String::new, |output| {
                    format!(" Its full output is in {}.", output.display())
                });
                let since = match files_changed_since {
                    true => {
                        " The files have changed since the run that failed here, and this says nothing about that."
                    }
                    false => "",
                };
                let told = match told {
                    Err(unread) => unread.in_words(check, directory),
                    Ok(told) => in_groups(told),
                };
                format!(
                    "Before the change, at {at}, {check} {ended}{job}.{output}{since}\n{told}\nWith the change the check is still failed, whichever failures were there before."
                )
            }
        }
    }
}

fn in_groups(told: &[(String, Told)]) -> String {
    [
        (Told::New, "New, failing only with the change"),
        (Told::Earlier, "Earlier, failing before the change too"),
        (
            Told::NoResultBefore,
            "Could not tell, since the run before the change shows no result for them",
        ),
        (
            Told::SeveralOfThatName,
            "Could not tell, since the name fits several results",
        ),
    ]
    .into_iter()
    .filter_map(|(group, heading)| {
        let names: Vec<&str> = told
            .iter()
            .filter(|(_, told)| *told == group)
            .map(|(name, _)| name.as_str())
            .collect();
        if names.is_empty() {
            return None;
        }
        let mut lines = vec![format!("{heading}: {}", names.len())];
        lines.extend(names.iter().take(NAMES_SHOWN).map(|name| {
            let shown: String = name.chars().take(NAME_CHARS).collect();
            format!("- {shown}")
        }));
        if names.len() > NAMES_SHOWN {
            lines.push(format!("and {} more", names.len() - NAMES_SHOWN));
        }
        Some(lines.join("\n"))
    })
    .collect::<Vec<_>>()
    .join("\n")
}

impl BeforeRun {
    pub fn in_words(&self, directory: Option<&Path>) -> String {
        match self {
            BeforeRun::Told(told) => told.in_words(directory),
            BeforeRun::NothingFailed { check } => format!(
                "{check} has no failure here to compare: it passed on these files, or never failed in this checkout. Call run_check with {check} first."
            ),
            BeforeRun::Running {
                check,
                commit,
                job,
                since,
                ran,
                time_limit,
                output,
            } => format!(
                "Still running {check} at commit {commit}, in a work tree of its own: it started at {since}, {:#} ago, and is stopped at its limit of {time_limit:#}, or when this session ends. Call {} to keep waiting; do not poll it with sleep in Bash. Full output for job {job} is in {}.",
                SignedDuration::from_secs(ran.as_secs()),
                call_with(check, directory),
                output.display()
            ),
            BeforeRun::WaitingForRoom { check, no_room } => format!(
                "Nothing has started: {no_room}. Call {} to try again.",
                call_with(check, directory)
            ),
            BeforeRun::CouldNotTell { check, commit, why } => format!(
                "Could not tell which failures of {check} were there before the change: at commit {commit}, {why}. The check is still failed."
            ),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            BeforeRun::Told(_) => "told",
            BeforeRun::NothingFailed { .. } => "nothing_failed",
            BeforeRun::Running { .. } => "running",
            BeforeRun::WaitingForRoom { .. } => "waiting_for_room",
            BeforeRun::CouldNotTell { .. } => "could_not_tell",
        }
    }
}

impl OwnerScope {
    fn start_of_the_change(&self, repo: &Repo) -> Result<Start, Error> {
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let here = Repo {
            root: self.checkout.clone(),
            ..repo.clone()
        };
        let commit = here.own_changes_start_with(&git, &here.branch, "HEAD")?;
        let tree = git.run(
            &self.checkout,
            &["rev-parse", &format!("{commit}^{{tree}}")],
        )?;
        Ok(Start { commit, tree })
    }

    pub fn failed_before(
        &self,
        store: &mut Store,
        repo: &Repo,
        finished: &FinishedCheck,
    ) -> Option<FailedBefore> {
        if finished.target.is_some() || !matches!(finished.judged, Judged::Fail { .. }) {
            return None;
        }
        let check = &self.check_asked_for(&finished.check).ok()?.1.run;
        let mut looked = || {
            let failed = FailedRun {
                output: finished.output.clone(),
                on: RanOn::kept(store, finished.job)?.started_on,
                files_changed_since: false,
            };
            let start = self.start_of_the_change(repo)?;
            let before = ran_before(store, check, &start)?;
            told(check, start, &failed, before)
        };
        looked()
            .inspect_err(|error| {
                tracing::warn!(
                    name: "check.not_compared_with_before",
                    owner_session = self.server,
                    check = check.name,
                    job = finished.job.0,
                    why = %error,
                    "check.not_compared_with_before"
                );
            })
            .ok()
    }

    pub fn run_before_the_change(
        &self,
        runner: &mut CheckRunner<'_>,
        repo: &Repo,
        ask: &BeforeAsk,
        (checks, copies, unanswered): (&OwnerChecks, &mut FilesCopies, &mut Unanswered),
        reader: Option<&ReviewReader<'_>>,
    ) -> Result<BeforeRun, Error> {
        let (_, check) = self.check_asked_for(&ask.check)?;
        if !check.runs_whole() {
            return Err(Error::NotComparedOnATarget {
                name: check.run.name,
            });
        }
        let check = &check.run;
        let span = tracing::info_span!(
            "check_before_the_change",
            owner_session = self.server,
            check = check.name
        );
        let _entered = span.enter();
        let answer = self.answer_before(
            runner,
            repo,
            (check, ask),
            (checks, copies, unanswered),
            reader,
        )?;
        tracing::info!(
            name: "check.compared_with_before",
            owner_session = self.server,
            check = check.name,
            answer = answer.name(),
            "check.compared_with_before"
        );
        Ok(answer)
    }

    fn answer_before(
        &self,
        runner: &mut CheckRunner<'_>,
        repo: &Repo,
        (check, ask): (&RunCheck, &BeforeAsk),
        (checks, copies, unanswered): (&OwnerChecks, &mut FilesCopies, &mut Unanswered),
        reader: Option<&ReviewReader<'_>>,
    ) -> Result<BeforeRun, Error> {
        let budget = Budget::start(runner.clock, ask.wait);
        let copied_for = CopiedFor::Owner(Box::new(self.clone()));
        let start = self.start_of_the_change(repo)?;
        let asked = json!({
            "before_the_change": check.name,
            "command": check.command,
            "commit": start.commit,
        })
        .to_string();
        let under_way = copied_for.copy_under_way(runner, copies, &asked)?;
        let job = match under_way {
            Some(job) if !ask.restart => job,
            under_way => {
                if let Some(job) = under_way {
                    copied_for.give_up_copy(runner, copies, job, unanswered)?;
                }
                self.remove_copies_left(runner, reader)?;
                let Some(failed) = self.failed_run_here(runner, check, checks)? else {
                    return Ok(BeforeRun::NothingFailed {
                        check: check.name.clone(),
                    });
                };
                let can_compare = results_in(&failed.output)?.is_ok();
                let known = match ask.restart && can_compare {
                    true => None,
                    false => {
                        ran_before(runner.store, check, &start)?.filter(RanBefore::can_be_read)
                    }
                };
                if known.is_some() || failed.is_on(&start) || !can_compare {
                    return told(check, start, &failed, known).map(BeforeRun::Told);
                }
                let run = Run::from(check);
                let copy = CopyAsk {
                    asked: &asked,
                    run: &run,
                    wait: ask.wait,
                };
                let of = CopyOf::Commit(&start.commit);
                match copied_for.start_copy(runner, copies, of, &copy, budget)? {
                    CopyStart::Started(job) => {
                        let on = self.tree_of(&job.spec.dir);
                        self.keep_start(runner, check, job.id, (on.as_deref(), None))?;
                        job.id
                    }
                    CopyStart::Joined(job) => job,
                    CopyStart::WaitingForRoom { no_room } => {
                        return Ok(BeforeRun::WaitingForRoom {
                            check: check.name.clone(),
                            no_room,
                        });
                    }
                    CopyStart::NotPrepared { why } => {
                        return Ok(BeforeRun::CouldNotTell {
                            check: check.name.clone(),
                            commit: start.commit,
                            why: format!("preparing its work tree failed, so nothing ran: {why}"),
                        });
                    }
                }
            }
        };
        let (ran, judged) = match follow_job(
            runner,
            &Run::from(check),
            job,
            (budget, AnswersAt::TheEnd),
            unanswered,
        )? {
            JobNow::Ended { ran, judged, .. } => (ran, judged),
            JobNow::Running {
                job,
                since,
                ran,
                time_limit,
                output,
                ..
            } => {
                return Ok(BeforeRun::Running {
                    check: check.name.clone(),
                    commit: start.commit,
                    job,
                    since,
                    ran,
                    time_limit,
                    output,
                });
            }
        };
        let ended = load_job(runner.store.sql()?, job)?;
        let (judged, _) = check.judged_by_tests_ran(judged, &ended.spec.output)?;
        let kept = self.keep_end(runner, &check.name, &ended, &judged);
        copied_for.done_with_copy(copies, job, unanswered)?;
        kept?;
        if let Judged::NoVerdict { why } = judged {
            return Ok(BeforeRun::CouldNotTell {
                check: check.name.clone(),
                commit: start.commit,
                why: format!(
                    "it gave no verdict: {why}. Its full output is in {}",
                    ran.output.display()
                ),
            });
        }
        let Some(failed) = self.failed_run_here(runner, check, checks)? else {
            return Ok(BeforeRun::NothingFailed {
                check: check.name.clone(),
            });
        };
        let before = RanBefore {
            passed: judged == Judged::Pass,
            job: Some(job),
            output: Some(ran.output),
        };
        told(check, start, &failed, Some(before)).map(BeforeRun::Told)
    }

    fn failed_run_here(
        &self,
        runner: &mut CheckRunner<'_>,
        check: &RunCheck,
        checks: &OwnerChecks,
    ) -> Result<Option<FailedRun>, Error> {
        let files = self.tree_of(&self.checkout);
        if let Some(files) = &files {
            match checks.verdict_on(runner.store, check, AskedFiles::here(files, None))? {
                OnTheseFiles::Failed(run) => {
                    return Ok(Some(FailedRun {
                        output: run.output,
                        on: Some(files.clone()),
                        files_changed_since: false,
                    }));
                }
                OnTheseFiles::Passed(_) | OnTheseFiles::PassSetAside(_) => return Ok(None),
                OnTheseFiles::NotHeardYet { .. } | OnTheseFiles::NeverRan => {}
            }
        }
        let failed: Vec<JobId> = runner
            .store
            .sql()?
            .prepare(
                "SELECT job FROM owner_check_run
                 WHERE check_name = ?1 AND command = ?2 AND verdict = 'fail' ORDER BY job DESC",
            )?
            .query_map(
                params![check.name, serde_json::to_string(&check.command)?],
                |row| row.get(0).map(JobId),
            )?
            .collect::<Result<_, _>>()?;
        for id in failed {
            let job = load_job(runner.store.sql()?, id)?;
            let ran_here = job
                .tag
                .as_deref()
                .and_then(OwnerJobTag::parse)
                .is_some_and(|tag| self.is_of_this_tree(&tag, &job));
            if !ran_here {
                continue;
            }
            let on = RanOn::kept(runner.store, id)?.started_on;
            return Ok(Some(FailedRun {
                output: job.spec.output,
                files_changed_since: on.is_none() || on != files,
                on,
            }));
        }
        Ok(None)
    }
}

impl FailedRun {
    fn is_on(&self, start: &Start) -> bool {
        self.on
            .as_deref()
            .is_some_and(|files| a_commit_can_hold(files) && git_tree_of(files) == start.tree)
    }
}

impl RanBefore {
    fn can_be_read(&self) -> bool {
        self.passed
            || self.output.as_deref().is_some_and(|output| {
                !matches!(results_in(output), Ok(Err(NotRead::NotKeptWhole)) | Err(_))
            })
    }
}

fn ran_before(
    store: &mut Store,
    check: &RunCheck,
    start: &Start,
) -> Result<Option<RanBefore>, Error> {
    let latest = VerdictsOnFiles::of(store, check, OnFiles::Commit(&start.tree))?.latest();
    let Some(latest) = latest else {
        return Ok(None);
    };
    let output = match latest.run.job {
        Some(job) => Some(load_job(store.sql()?, job)?.spec.output),
        None => None,
    };
    Ok(Some(RanBefore {
        passed: latest.passed,
        job: latest.run.job,
        output,
    }))
}

fn told(
    check: &RunCheck,
    start: Start,
    failed: &FailedRun,
    before: Option<RanBefore>,
) -> Result<FailedBefore, Error> {
    let before = if failed.is_on(&start) {
        BeforeTheChange::NothingChanged
    } else {
        match (before, results_in(&failed.output)?) {
            (None, Ok(_)) => BeforeTheChange::NoVerdictKept,
            (None, Err(not_read)) => BeforeTheChange::NothingToCompare(not_read),
            (Some(ran), now) => BeforeTheChange::Ran {
                told: compared(now, &ran)?,
                passed: ran.passed,
                job: ran.job,
                output: ran.output,
                files_changed_since: failed.files_changed_since,
            },
        }
    };
    Ok(FailedBefore {
        check: check.name.clone(),
        commit: start.commit,
        before,
    })
}
