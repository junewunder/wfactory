use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use machines::github::{Event, State};
use machines::{Illegal, Machine, step};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::git::{Ran, ToolError};
use crate::pull_request::Gh;

pub const GITHUB_FILE: &str = "wf/github.json";
pub const GITHUB_FILE_ENV: &str = "WF_GITHUB_FILE";
pub const FIRST_WAIT: Duration = Duration::from_secs(60);
pub const LONGEST_WAIT: Duration = Duration::from_secs(8 * 60);
pub const PATIENCE: Duration = Duration::from_secs(15 * 60);
pub const SPREAD: Duration = Duration::from_secs(10);
pub const REFUSALS_FORGOTTEN_AFTER: SignedDuration = SignedDuration::from_mins(10);
pub const LONGEST_RESET: SignedDuration = SignedDuration::from_mins(65);
pub const REFUSAL_AHEAD: SignedDuration = SignedDuration::from_mins(5);
pub const RATE_LIMIT_WORDS: [&str; 3] = ["rate limit", "abuse detection", "submitted too quickly"];
pub const HOURLY_RESOURCES: [&str; 2] = ["core", "graphql"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backoff {
    pub file: Option<PathBuf>,
    pub first_wait: Duration,
    pub longest_wait: Duration,
    pub patience: Duration,
    pub spread: Duration,
}

impl Default for Backoff {
    fn default() -> Backoff {
        Backoff {
            file: None,
            first_wait: FIRST_WAIT,
            longest_wait: LONGEST_WAIT,
            patience: PATIENCE,
            spread: SPREAD,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    #[serde(default)]
    pub first_at: Option<Timestamp>,
    pub at: Timestamp,
    pub until: Timestamp,
    pub refusals: u32,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubCalls {
    #[serde(serialize_with = "state_name", deserialize_with = "state_named")]
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Refused>,
}

impl Default for GithubCalls {
    fn default() -> GithubCalls {
        GithubCalls {
            state: State::INITIAL,
            last: None,
        }
    }
}

fn state_name<S: Serializer>(state: &State, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(state)
}

fn state_named<'de, D: Deserializer<'de>>(deserializer: D) -> Result<State, D::Error> {
    let name = String::deserialize(deserializer)?;
    State::from_str(&name).map_err(|_| {
        serde::de::Error::custom(format!("{name:?} is no state of the github machine"))
    })
}

impl GithubCalls {
    pub fn backing_off(&self, now: Timestamp) -> Option<&Refused> {
        self.unanswered_refusal(now).filter(|last| last.until > now)
    }

    pub fn unanswered_refusal(&self, now: Timestamp) -> Option<&Refused> {
        self.refusal_unanswered_when(now, now)
    }

    fn refusal_unanswered_when(&self, began: Timestamp, now: Timestamp) -> Option<&Refused> {
        let refused = self.recent_refusal(began)?;
        let ahead = refused.at > now.saturating_add(REFUSAL_AHEAD).unwrap_or(now);
        (self.state == State::BackingOff && !ahead).then_some(refused)
    }

    fn recent_refusal(&self, now: Timestamp) -> Option<&Refused> {
        self.last.as_ref().filter(|last| {
            last.until
                .saturating_add(REFUSALS_FORGOTTEN_AFTER)
                .unwrap_or(last.until)
                >= now
        })
    }

    fn moved(&mut self, event: Event, last: Option<Refused>) -> Result<(), Illegal> {
        let to = step(self.state, event)?;
        tracing::info!(
            name: "github.moved",
            machine = State::NAME,
            from = %self.state,
            event = %event,
            to = %to,
            refusals = last.as_ref().map(|last| last.refusals),
            until = last.as_ref().map(|last| last.until.to_string()),
            "github.moved"
        );
        self.state = to;
        self.last = last;
        Ok(())
    }

    pub fn refused(
        &mut self,
        backoff: &Backoff,
        why: &str,
        now: Timestamp,
        resets_at: impl FnOnce() -> Option<Timestamp>,
    ) -> Result<Refused, Illegal> {
        self.refused_what_began(now, backoff, why, now, resets_at)
    }

    pub(crate) fn refused_what_began(
        &mut self,
        began: Timestamp,
        backoff: &Backoff,
        why: &str,
        now: Timestamp,
        resets_at: impl FnOnce() -> Option<Timestamp>,
    ) -> Result<Refused, Illegal> {
        if let Some(already) = self.backing_off(now) {
            return Ok(already.clone());
        }
        let refusals = self
            .recent_refusal(began)
            .map_or(0, |last| last.refusals)
            .saturating_add(1);
        let wait = backoff
            .first_wait
            .saturating_mul(1u32 << (refusals - 1).min(16))
            .min(backoff.longest_wait);
        let after = |wait: SignedDuration| now.saturating_add(wait).unwrap_or(now);
        let waited_out = after(SignedDuration::try_from(wait).unwrap_or(LONGEST_RESET));
        let until = resets_at()
            .map_or(waited_out, |reset| reset.max(waited_out))
            .min(after(LONGEST_RESET));
        let first_at = self
            .refusal_unanswered_when(began, now)
            .map_or(now, |last| last.first_at.unwrap_or(last.at));
        let refused = Refused {
            first_at: Some(first_at),
            at: now,
            until,
            refusals,
            why: why.to_owned(),
        };
        self.moved(Event::Refused, Some(refused.clone()))?;
        Ok(refused)
    }

    pub fn answered(&mut self, began: Timestamp) -> Result<bool, Illegal> {
        let after_the_wait = self.last.as_ref().is_none_or(|last| last.until <= began);
        if self.state != State::BackingOff || !after_the_wait {
            return Ok(false);
        }
        self.moved(Event::Answered, self.last.clone())?;
        Ok(true)
    }
}

pub fn refused_for_rate_limit(ran: &Ran) -> Option<String> {
    if ran.code == Some(0) {
        return None;
    }
    refusal_in(&ran.stderr)
}

fn refusal_in(said: &str) -> Option<String> {
    said.lines()
        .find(|line| {
            let line = line.to_lowercase();
            RATE_LIMIT_WORDS.iter().any(|words| line.contains(words))
        })
        .map(|line| line.trim().to_owned())
}

#[derive(Deserialize)]
struct RateLimitShown {
    #[serde(default)]
    resources: BTreeMap<String, Resource>,
}

#[derive(Deserialize)]
struct Resource {
    remaining: u64,
    reset: i64,
}

pub fn spent_until(rate_limit: &str, now: Timestamp) -> Option<Timestamp> {
    let shown: RateLimitShown = serde_json::from_str(rate_limit).ok()?;
    shown
        .resources
        .iter()
        .filter(|(name, resource)| {
            HOURLY_RESOURCES.contains(&name.as_str()) && resource.remaining == 0
        })
        .filter_map(|(_, resource)| Timestamp::from_second(resource.reset).ok())
        .filter(|reset| *reset > now)
        .max()
}

pub fn github_file() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(GITHUB_FILE_ENV)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Some(path);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .map(|home| home.join(".local").join("state").join(GITHUB_FILE))
}

pub fn read_github(path: &Path) -> GithubCalls {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(name: "github.unreadable", path = %path.display(), why = %error, "github.unreadable");
            }
            return GithubCalls::default();
        }
    };
    serde_json::from_str(&text).unwrap_or_else(|error| {
        tracing::warn!(name: "github.unreadable", path = %path.display(), why = %error, "github.unreadable");
        GithubCalls::default()
    })
}

pub(crate) fn write_github(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    let text = serde_json::to_string(value)?;
    let partial = path.with_extension(format!("{}.partial", std::process::id()));
    let mut file = std::fs::File::options()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&partial)?;
    writeln!(file, "{text}")?;
    std::fs::rename(&partial, path)
}

pub(crate) fn hold_github(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    Ok(lock)
}

static SHARED_FILE: OnceLock<Option<PathBuf>> = OnceLock::new();

pub fn share_github_file(file: Option<PathBuf>) {
    SHARED_FILE.get_or_init(|| file);
}

impl Backoff {
    pub fn file(&self) -> Option<&Path> {
        self.file
            .as_deref()
            .or_else(|| SHARED_FILE.get().and_then(|shared| shared.as_deref()))
    }

    pub(crate) fn known(&self, own: &GithubCalls) -> GithubCalls {
        match self.file() {
            Some(path) => read_github(path),
            None => own.clone(),
        }
    }

    pub(crate) fn change<T>(
        &self,
        own: &mut GithubCalls,
        change: impl FnOnce(&mut GithubCalls) -> Result<T, Illegal>,
    ) -> Option<T> {
        let Some(path) = self.file() else {
            return said(change(own));
        };
        let held = hold_github(path);
        if let Err(error) = &held {
            tracing::warn!(name: "github.not_recorded", path = %path.display(), why = %error, "github.not_recorded");
        }
        let before = read_github(path);
        let mut calls = before.clone();
        let changed = said(change(&mut calls));
        if calls != before
            && let Err(error) = write_github(path, &calls)
        {
            tracing::warn!(name: "github.not_recorded", path = %path.display(), why = %error, "github.not_recorded");
        }
        *own = calls;
        changed
    }

    fn spread_now(&self, now: Timestamp) -> Duration {
        let spread = u64::try_from(self.spread.as_millis()).unwrap_or(u64::MAX);
        if spread == 0 {
            return Duration::ZERO;
        }
        let seed = u64::from(now.subsec_nanosecond().unsigned_abs())
            ^ u64::from(std::process::id()).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        Duration::from_millis(seed % spread)
    }
}

fn waits_out(gh: &Gh, refused: &Refused, waited: &mut Duration, args: &[&str]) -> bool {
    let now = gh.clock.now();
    let needed = refused
        .until
        .duration_since(now)
        .max(SignedDuration::ZERO)
        .unsigned_abs()
        .saturating_add(gh.backoff.spread_now(now));
    let left = gh.backoff.patience.saturating_sub(*waited);
    let wait = needed.min(left);
    if !wait.is_zero() {
        tracing::info!(
            name: "gh.waits_out_rate_limit",
            args = crate::gh_log::shown(args),
            until = %refused.until,
            wait_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
            "gh.waits_out_rate_limit"
        );
        gh.clock
            .sleep(SignedDuration::try_from(wait).unwrap_or(SignedDuration::MAX));
        *waited = waited.saturating_add(wait);
    }
    needed <= left && !left.is_zero()
}

fn said<T>(changed: Result<T, Illegal>) -> Option<T> {
    changed
        .inspect_err(|illegal| {
            tracing::warn!(name: "github.illegal", why = %illegal, "github.illegal");
        })
        .ok()
}

fn rate_limited(gh: &Gh, dir: &Path, args: &[&str], refused: &Refused) -> ToolError {
    let error = || ToolError::RateLimited {
        program: gh.program.display().to_string(),
        args: crate::gh_log::shown(args),
        dir: dir.to_path_buf(),
        until: refused.until,
        why: refused.why.clone(),
    };
    crate::gather::tool_failure(error)
}

fn wait_before(
    gh: &Gh,
    dir: &Path,
    args: &[&str],
    own: &GithubCalls,
    waited: &mut Duration,
) -> Result<(), ToolError> {
    while let Some(refused) = gh.backoff.known(own).backing_off(gh.clock.now()) {
        if !waits_out(gh, refused, waited, args) {
            return Err(rate_limited(gh, dir, args, refused));
        }
    }
    Ok(())
}

fn record(
    gh: &Gh,
    (dir, env): (&Path, &[(&str, &str)]),
    args: &[&str],
    own: &mut GithubCalls,
    began: Timestamp,
    refusal: Option<String>,
    stderr: Option<&str>,
) -> Option<Refused> {
    let backoff = &gh.backoff;
    let Some(why) = refusal else {
        if backoff.known(own).state == State::BackingOff {
            backoff.change(own, |calls| calls.answered(began));
        }
        return None;
    };
    let at = gh.clock.now();
    backoff.change(own, |calls| {
        calls.refused(backoff, &why, at, || {
            let rate_limit = match gh.ran_once(dir, &["api", "rate_limit"], env) {
                Ok(shown) if shown.code == Some(0) => shown.stdout.trim().to_owned(),
                Ok(shown) => shown.stderr.trim().to_owned(),
                Err(error) => error.to_string(),
            };
            tracing::warn!(
                name: "gh.rate_limited",
                args = crate::gh_log::shown(args),
                stderr = stderr.unwrap_or(&why),
                rate_limit,
                "gh.rate_limited"
            );
            spent_until(&rate_limit, at)
        })
    })
}

pub(crate) fn ran(
    gh: &Gh,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> Result<Ran, ToolError> {
    ran_using(gh, dir, args, env, || gh.ran_once(dir, args, env))
}

pub(crate) fn ran_using(
    gh: &Gh,
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    mut call: impl FnMut() -> Result<Ran, ToolError>,
) -> Result<Ran, ToolError> {
    let mut own = GithubCalls::default();
    let mut waited = Duration::ZERO;
    loop {
        wait_before(gh, dir, args, &own, &mut waited)?;
        let began = gh.clock.now();
        let ran = call()?;
        let Some(refused) = record(
            gh,
            (dir, env),
            args,
            &mut own,
            began,
            refused_for_rate_limit(&ran),
            Some(&ran.stderr),
        ) else {
            return Ok(ran);
        };
        let refused_call = gh
            .clock
            .now()
            .duration_since(began)
            .max(SignedDuration::ZERO);
        waited = waited.saturating_add(refused_call.unsigned_abs());
        if !waits_out(gh, &refused, &mut waited, args) {
            return Err(rate_limited(gh, dir, args, &refused));
        }
    }
}

pub const GITHUB_JOB: &str = "--wf-job-gh";
pub const GITHUB_SIGN_IN_EXIT: u8 = 4;

pub fn run_github_job(gh: &Gh, args: &[&str]) -> Result<crate::git::RanBytes, ToolError> {
    let command = gh.token_command.as_ref().ok_or(ToolError::SignIn {
        why: "no factory token command was found for this job",
    })?;
    let dir = Path::new(".");
    gh.with_token(dir, args, &[], command, |env| {
        let output = std::process::Command::new(&gh.program)
            .args(args)
            .envs(env.iter().copied())
            .output()
            .map_err(|source| ToolError::Spawn {
                program: gh.program.display().to_string(),
                args: crate::gh_log::shown(args),
                dir: dir.to_owned(),
                source,
            })?;
        Ok(crate::git::RanBytes {
            code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    })
}

pub(crate) fn job_launcher() -> Result<[String; 2], crate::Error> {
    os::executable()
        .map(|exe| [exe.to_string_lossy().into_owned(), GITHUB_JOB.to_owned()])
        .map_err(|_| {
            ToolError::SignIn {
                why: "cannot find the factory executable to sign in for the job",
            }
            .into()
        })
}

pub(crate) fn check_job_sign_in(job: &jobs::Job) -> Result<(), crate::Error> {
    if let Some(jobs::Ended::Exited { code }) = job.ending.as_ref().map(|ending| &ending.ended)
        && *code == i32::from(GITHUB_SIGN_IN_EXIT)
    {
        return Err(ToolError::SignIn {
            why: "the token command failed or GitHub refused the replacement token",
        }
        .into());
    }
    Ok(())
}

fn job_args(command: &[String]) -> Vec<&str> {
    let skip = if command.get(1).is_some_and(|arg| arg == GITHUB_JOB) {
        2
    } else {
        1
    };
    command.iter().skip(skip).map(String::as_str).collect()
}

impl Gh {
    pub(crate) fn for_job(&self, run: &crate::Run) -> Option<Gh> {
        let path = Path::new(run.command.first()?);
        if path != self.program && path.file_name()? != "gh" && !crate::issues::is_issue_step(run) {
            return None;
        }
        Some(Gh {
            program: path.to_owned(),
            ..self.clone()
        })
    }

    pub(crate) fn before_job(
        &self,
        request: &jobs::Request,
        waited: &mut Duration,
    ) -> Result<(), ToolError> {
        let args = job_args(&request.command);
        wait_before(self, &request.dir, &args, &GithubCalls::default(), waited)
    }

    pub(crate) fn job_ended(
        &self,
        job: &jobs::Job,
        past_its_limit: Option<SignedDuration>,
    ) -> Result<(), crate::Error> {
        let Some(ended) = job.ending.as_ref().map(|ending| &ending.ended) else {
            return Ok(());
        };
        if job.spec.command.get(1).is_some_and(|arg| arg == GITHUB_JOB) {
            check_job_sign_in(job)?;
        }
        let args = job_args(&job.spec.command);
        let unanswered = |why| crate::Error::Unanswered {
            asked: format!("gh {}", args[..args.len().min(2)].join(" ")),
            why,
        };
        if let jobs::Ended::Exited { code } = ended {
            let dir = &job.spec.dir;
            let said = if *code == 0 {
                JobSaid::default()
            } else {
                failed_job_said(&job.spec.output)?
            };
            if let Some(refused) = record(
                self,
                (dir, &[]),
                &args,
                &mut GithubCalls::default(),
                job.launched_at,
                said.refusal,
                None,
            ) {
                return Err(rate_limited(self, dir, &args, &refused).into());
            }
            if let Some(why) = crate::outage::unanswered_in(&said.last_lines) {
                return Err(unanswered(why));
            }
        }
        match past_its_limit {
            Some(limit) if *ended != (jobs::Ended::Exited { code: 0 }) && !watches(&args) => {
                Err(unanswered(crate::tools::past_its_limit(limit)))
            }
            _ => Ok(()),
        }
    }
}

const LINES_OF_GHS_OWN_ERROR: usize = 3;

fn watches(args: &[&str]) -> bool {
    args.get(1) == Some(&"watch") || args.contains(&"--watch")
}

#[derive(Default)]
struct JobSaid {
    refusal: Option<String>,
    last_lines: String,
}

fn failed_job_said(output: &Path) -> Result<JobSaid, crate::Error> {
    let io = |source| crate::Error::Io {
        what: "read",
        path: output.to_owned(),
        source,
    };
    let file = match std::fs::File::open(output) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(JobSaid::default()),
        Err(error) => return Err(io(error)),
    };
    let mut last_lines = VecDeque::new();
    for line in BufReader::new(file).split(b'\n') {
        let line = String::from_utf8_lossy(&line.map_err(io)?).into_owned();
        if let Some(refusal) = refusal_in(&line) {
            return Ok(JobSaid {
                refusal: Some(refusal),
                ..JobSaid::default()
            });
        }
        if line.trim().is_empty() {
            continue;
        }
        if last_lines.len() == LINES_OF_GHS_OWN_ERROR {
            last_lines.pop_front();
        }
        last_lines.push_back(line);
    }
    Ok(JobSaid {
        refusal: None,
        last_lines: Vec::from(last_lines).join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use jiff::{SignedDuration, Timestamp};
    use machines::github::State;

    use super::{
        Backoff, FIRST_WAIT, GithubCalls, LONGEST_RESET, LONGEST_WAIT, REFUSALS_FORGOTTEN_AFTER,
        refused_for_rate_limit, spent_until,
    };
    use crate::git::Ran;

    fn at(minutes: i64) -> Timestamp {
        Timestamp::UNIX_EPOCH
            .checked_add(SignedDuration::from_mins(minutes))
            .unwrap()
    }

    fn refused(code: i32, stderr: &str) -> Ran {
        Ran {
            code: Some(code),
            stdout: String::new(),
            stderr: stderr.to_owned(),
        }
    }

    #[test]
    fn githubs_wordings_for_its_hourly_and_secondary_limits_are_refusals_and_other_failures_are_not()
     {
        for stderr in [
            "GraphQL: API rate limit already exceeded for user ID 1234.",
            "HTTP 403: API rate limit exceeded for user ID 1234. (https://api.github.com/repos/o/r/pulls/3)",
            "HTTP 403: You have exceeded a secondary rate limit. Please wait a few minutes before you try again.",
            "HTTP 403: You have triggered an abuse detection mechanism.",
            "GraphQL: was submitted too quickly",
        ] {
            assert_eq!(
                refused_for_rate_limit(&refused(1, stderr)).as_deref(),
                Some(stderr)
            );
        }
        assert_eq!(
            refused_for_rate_limit(&refused(1, "no pull requests found for branch \"wf/3\"")),
            None
        );
        assert_eq!(
            refused_for_rate_limit(&refused(0, "warning: the rate limit is close")),
            None
        );
    }

    #[test]
    fn each_refusal_in_a_row_doubles_the_wait_up_to_the_longest_and_a_quiet_spell_forgets_them() {
        let backoff = Backoff::default();
        let mut calls = GithubCalls::default();
        let mut now = at(0);
        let mut waits = Vec::new();
        for _ in 0..6 {
            let refused = calls.refused(&backoff, "rate limit", now, || None).unwrap();
            waits.push(refused.until.duration_since(now).unsigned_abs());
            now = refused.until;
        }
        assert_eq!(
            waits,
            vec![
                FIRST_WAIT,
                FIRST_WAIT * 2,
                FIRST_WAIT * 4,
                LONGEST_WAIT,
                LONGEST_WAIT,
                LONGEST_WAIT
            ]
        );
        assert!(calls.answered(now).unwrap());
        assert_eq!(calls.state, State::Answering);
        let soon = now.checked_add(SignedDuration::from_mins(1)).unwrap();
        let again = calls
            .clone()
            .refused(&backoff, "rate limit", soon, || None)
            .unwrap();
        assert_eq!(again.refusals, 7);
        assert_eq!(
            again.first_at,
            Some(soon),
            "an answer ends the refusal streak even while the wait still doubles"
        );
        let later = now
            .checked_add(REFUSALS_FORGOTTEN_AFTER)
            .unwrap()
            .checked_add(SignedDuration::from_secs(1))
            .unwrap();
        let afresh = calls
            .refused(&backoff, "rate limit", later, || None)
            .unwrap();
        assert_eq!(afresh.refusals, 1);
        assert_eq!(
            afresh.until.duration_since(later).unsigned_abs(),
            FIRST_WAIT
        );
    }

    #[test]
    fn a_refusal_during_a_back_off_joins_it_and_only_a_call_begun_after_the_wait_ends_it() {
        let backoff = Backoff::default();
        let mut calls = GithubCalls::default();
        let first = calls
            .refused(&backoff, "rate limit", at(10), || None)
            .unwrap();
        let joined = calls
            .refused(&backoff, "another call", at(10), || {
                panic!("a refusal that joins a back-off asks GitHub nothing")
            })
            .unwrap();
        assert_eq!(joined, first);
        assert!(!calls.answered(at(9)).unwrap());
        let during = first
            .until
            .checked_sub(SignedDuration::from_secs(1))
            .unwrap();
        assert!(!calls.answered(during).unwrap());
        assert_eq!(calls.state, State::BackingOff);
        assert_eq!(calls.backing_off(at(10)), Some(&first));
        assert_eq!(calls.backing_off(first.until), None);
        assert!(calls.answered(at(11)).unwrap());
        assert_eq!(calls.backing_off(at(10)), None);
        assert!(!calls.answered(at(12)).unwrap());
    }

    #[test]
    fn a_spent_hourly_limit_is_waited_out_to_its_reset_and_never_past_the_longest_reset() {
        let backoff = Backoff {
            first_wait: Duration::from_secs(1),
            ..Backoff::default()
        };
        let now = at(0);
        let reset = at(40);
        let shown = format!(
            r#"{{"resources":{{"core":{{"limit":5000,"remaining":4000,"reset":{}}},"graphql":{{"limit":5000,"remaining":0,"reset":{}}},"search":{{"limit":30,"remaining":0,"reset":{}}}}}}}"#,
            at(50).as_second(),
            reset.as_second(),
            at(55).as_second()
        );
        assert_eq!(spent_until(&shown, now), Some(reset));
        assert_eq!(spent_until(&shown, at(41)), None);
        assert_eq!(spent_until("gh: not logged in", now), None);
        let refused = GithubCalls::default()
            .refused(&backoff, "rate limit", now, || spent_until(&shown, now))
            .unwrap();
        assert_eq!(refused.until, reset);
        let far = GithubCalls::default()
            .refused(&backoff, "rate limit", now, || Some(at(600)))
            .unwrap();
        assert_eq!(far.until, now.checked_add(LONGEST_RESET).unwrap());
    }

    #[test]
    fn the_file_reads_back_what_was_written_and_a_refusal_dated_ahead_of_the_clock_is_not_believed()
    {
        let backoff = Backoff::default();
        let mut calls = GithubCalls::default();
        calls
            .refused(&backoff, "rate limit", at(30), || None)
            .unwrap();
        let text = serde_json::to_string(&calls).unwrap();
        assert!(text.contains(r#""state":"backing_off""#), "{text}");
        let read: GithubCalls = serde_json::from_str(&text).unwrap();
        assert_eq!(read, calls);
        assert!(read.backing_off(at(30)).is_some());
        assert!(read.backing_off(at(0)).is_none());
        assert!(serde_json::from_str::<GithubCalls>(r#"{"state":"asleep"}"#).is_err());
    }
}
