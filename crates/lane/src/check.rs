use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use jiff::{SignedDuration, Timestamp};
use jobs::{Ended, Ending, Job, StoredSpec};
use os::RunnerKind;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::already_passed::{OnFiles, VerdictsOnFiles};
use crate::build::{Build, Built};
use crate::files_here::{
    a_commit_can_hold, files_as_they_stand, git_tree_of, hold_submodules, may_list_a_submodule,
    submodules_of,
};
use crate::journal::InFlight;
use crate::keyed::{KeyOf, Keyed};
use crate::missing_check_program::MissingCheckProgram;
use crate::name_pattern::{BadNamePattern, NamePattern};
use crate::session::{Candidate, WF_ATTEMPT, WF_BASE_OF, WF_STATE_DIR, WF_UNIT};
use crate::shown_output::shown_at_the_end;
use crate::tests_ran::{MustRunTests, TestsRan};
use crate::unsteady::{NotOnRecordYet, unsteady_among};
use crate::wait::{Launch, Waited, run_ms};
use crate::what_failed::{failures_shown, shown_then_tail};
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub const CHECK_STEP: &str = "check";
pub const OUTPUT_TAIL_BYTES: u64 = jobs::CUT_KEEPS_BYTES;
pub const NOT_AT_CANDIDATE: &str = "the workspace is not at the candidate";
pub const NO_CHECKS: &str = "no checks were given";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Check {
    Run(RunCheck),
    MayChange(MayChange),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCheck {
    pub name: String,
    pub command: Vec<String>,
    pub time_limit: SignedDuration,
    pub memory_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_needed: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyed: Option<Keyed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub red_at_base: Option<WhenRedAtBase>,
    #[serde(default, skip_serializing_if = "MustRunTests::is_on_a_target")]
    pub must_run_tests: MustRunTests,
}

impl RunCheck {
    pub(crate) fn failure_names(&self) -> Option<&FailureNames> {
        match &self.red_at_base {
            Some(WhenRedAtBase::NoNewFailures(names)) => Some(names),
            Some(WhenRedAtBase::SameExit) | None => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhenRedAtBase {
    SameExit,
    NoNewFailures(FailureNames),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FailureNames(NamePattern);

impl TryFrom<String> for FailureNames {
    type Error = Error;

    fn try_from(pattern: String) -> Result<FailureNames, Error> {
        FailureNames::new(&pattern)
    }
}

impl From<FailureNames> for String {
    fn from(names: FailureNames) -> String {
        names.pattern().to_owned()
    }
}

impl FailureNames {
    pub fn new(pattern: &str) -> Result<FailureNames, Error> {
        NamePattern::try_from(pattern.to_owned())
            .map(FailureNames)
            .map_err(|BadNamePattern { pattern, why }| Error::BadFailuresPattern { pattern, why })
    }

    pub fn pattern(&self) -> &str {
        self.0.pattern()
    }

    pub fn named_in(&self, output: impl std::io::BufRead) -> std::io::Result<Vec<String>> {
        Ok(self.0.named_in(output)?.into_iter().collect())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Globs {
    patterns: Vec<String>,
    set: GlobSet,
}

impl PartialEq for Globs {
    fn eq(&self, other: &Globs) -> bool {
        self.patterns == other.patterns
    }
}

impl Eq for Globs {}

impl Globs {
    pub(crate) fn new(
        patterns: impl IntoIterator<Item = impl Into<String>>,
        bad: impl Fn(String, String) -> Error,
    ) -> Result<Globs, Error> {
        let patterns: Vec<String> = patterns.into_iter().map(Into::into).collect();
        let mut set = GlobSetBuilder::new();
        for pattern in &patterns {
            let glob = GlobBuilder::new(pattern)
                .literal_separator(true)
                .build()
                .map_err(|error| bad(pattern.clone(), error.kind().to_string()))?;
            set.add(glob);
        }
        let set = set.build().map_err(|error| {
            bad(
                error.glob().unwrap_or_default().to_owned(),
                error.kind().to_string(),
            )
        })?;
        Ok(Globs { patterns, set })
    }

    pub(crate) fn patterns(&self) -> &[String] {
        &self.patterns
    }

    pub(crate) fn matches(&self, path: &str) -> bool {
        self.set.is_match(path)
    }
}

pub const MAY_CHANGE_CHECK: &str = "may change";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "MayChangePatterns", into = "MayChangePatterns")]
pub struct MayChange {
    globs: Globs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MayChangePatterns {
    may_change: Vec<String>,
}

impl TryFrom<MayChangePatterns> for MayChange {
    type Error = Error;

    fn try_from(patterns: MayChangePatterns) -> Result<MayChange, Error> {
        MayChange::new(patterns.may_change)
    }
}

impl From<MayChange> for MayChangePatterns {
    fn from(may_change: MayChange) -> MayChangePatterns {
        MayChangePatterns {
            may_change: may_change.globs.patterns,
        }
    }
}

impl MayChange {
    pub fn new(patterns: impl IntoIterator<Item = impl Into<String>>) -> Result<MayChange, Error> {
        Ok(MayChange {
            globs: Globs::new(patterns, |pattern, why| Error::BadPattern { pattern, why })?,
        })
    }

    pub fn patterns(&self) -> &[String] {
        self.globs.patterns()
    }

    pub fn allows(&self, path: &str) -> bool {
        self.globs.matches(path)
    }

    pub fn outside<'p>(&self, paths: &'p [String]) -> Vec<&'p str> {
        paths
            .iter()
            .map(String::as_str)
            .filter(|path| !self.allows(path))
            .collect()
    }
}

impl Check {
    pub fn may_change(
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Check, Error> {
        Ok(Check::MayChange(MayChange::new(patterns)?))
    }

    pub fn name(&self) -> &str {
        match self {
            Check::Run(run) => &run.name,
            Check::MayChange(_) => MAY_CHANGE_CHECK,
        }
    }

    pub(crate) fn ran_past_its_limit(&self, failed: &Findings) -> bool {
        matches!(self, Check::Run(run) if run.name == failed.check
            && failed.exit.is_none()
            && failed.why.starts_with(&crate::tools::past_its_limit(run.time_limit)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Checked {
    commit: String,
    checks: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    red_at_base: Vec<RedAtBase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedAtBase {
    pub check: String,
    pub base: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<String>,
}

impl RedAtBase {
    pub fn describe(&self) -> String {
        let mut said = format!(
            "the check {} fails at the base {} too, so the gate passed it",
            self.check, self.base
        );
        if !self.failures.is_empty() {
            said.push_str(&format!(
                ": the change adds no failure to {}",
                self.failures.join(", ")
            ));
        }
        said
    }
}

impl Checked {
    pub(crate) fn of(commit: String, checks: Vec<String>) -> Checked {
        Checked {
            commit,
            checks,
            red_at_base: Vec::new(),
        }
    }

    pub fn red_at_base(&self) -> &[RedAtBase] {
        &self.red_at_base
    }

    pub fn commit(&self) -> &str {
        &self.commit
    }

    pub fn checks(&self) -> &[String] {
        &self.checks
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Findings {
    pub check: String,
    pub exit: Option<i32>,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what_failed: Option<Box<str>>,
    pub output_tail: String,
}

impl Findings {
    pub fn output(&self) -> String {
        shown_then_tail(self.what_failed.as_deref(), &self.output_tail)
    }
}

impl std::fmt::Display for Findings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the check {} failed ({})", self.check, self.why)?;
        match self.output().trim_end() {
            "" => write!(f, "."),
            printed => write!(f, ":\n{printed}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pass(Checked),
    Fail(Findings),
    NoVerdict { check: String, why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Judged {
    Pass,
    Fail { exit: Option<i32>, why: String },
    NoVerdict { why: String },
}

impl Judged {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Judged::Pass => "pass",
            Judged::Fail { .. } => "fail",
            Judged::NoVerdict { .. } => "no_verdict",
        }
    }
}

pub const COULD_NOT_RUN: [i32; 3] = [75, 126, 127];

pub const CANNOT_FENCE: &str = "could not run inside the fence outside its tree";

const SAID_BY_SANDBOX_EXEC: &str = "sandbox-exec: ";

pub fn fenced_verdict(spec: &StoredSpec, ended: &Ended, judged: Judged) -> Result<Judged, Error> {
    let runner = spec.runner.as_deref().and_then(|word| word.parse().ok());
    let runner = runner.unwrap_or(RunnerKind::Systemd);
    let code = match ended {
        Ended::Exited { code } if runner.may_say_the_fence_failed(*code) => *code,
        _ => return Ok(judged),
    };
    let why = match runner {
        RunnerKind::Systemd => format!(
            "{CANNOT_FENCE}: exit {code}, which systemd gives when it cannot set a job up and wf's network guard gives when systemd skipped the job's own network; a fenced command that itself exits {} to {} gets no verdict too, since the two cannot be told apart, so make the command exit otherwise",
            os::SETUP_EXIT_CODES.start(),
            os::SETUP_EXIT_CODES.end()
        ),
        RunnerKind::Supervisor => {
            let [not_accepted, not_applied] = os::SANDBOX_EXEC_EXIT_CODES;
            let said = first_line(&spec.output)?
                .filter(|line| line.starts_with(SAID_BY_SANDBOX_EXEC))
                .map_or_else(String::new, |line| format!(" (it said {line:?})"));
            format!(
                "{CANNOT_FENCE}: exit {code}{said}, which macOS's sandbox-exec gives when it does not accept the profile wf wrote ({not_accepted}) or cannot apply it, as inside another sandbox ({not_applied}); a fenced command that itself exits {not_accepted} or {not_applied} gets no verdict too, since the two cannot be told apart, so make the command exit otherwise"
            )
        }
    };
    Ok(Judged::NoVerdict { why })
}

fn first_line(output: &Path) -> Result<Option<String>, Error> {
    let mut line = Vec::new();
    let read = std::fs::File::open(output)
        .and_then(|file| BufReader::new(file.take(OUTPUT_TAIL_BYTES)).read_until(b'\n', &mut line));
    match read {
        Ok(_) => Ok(Some(String::from_utf8_lossy(&line).trim_end().to_owned())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(Error::Io {
            what: "read",
            path: output.to_path_buf(),
            source,
        }),
    }
}

pub(crate) fn ending_of(job: &Job) -> Ending {
    job.ending.clone().unwrap_or_else(|| {
        Ending::from(Ended::Lost {
            why: String::from("no ending recorded"),
        })
    })
}

pub(crate) fn was_stopped(job: &Job) -> bool {
    job.ending
        .as_ref()
        .is_some_and(|ending| ending.ended == Ended::Stopped)
}

pub const DISK_WAS_FULL: &str = "says nothing about the work, as the disk was full when it ended";

pub fn verdict_of(ending: &Ending, timed_out: bool, limit: SignedDuration) -> Judged {
    let judged = verdict_with_room(&ending.ended, timed_out, limit);
    match (judged, &ending.full_disk) {
        (Judged::Fail { why, .. }, Some(disk)) => Judged::NoVerdict {
            why: format!("{why}, which {DISK_WAS_FULL}: {disk}"),
        },
        (judged, _) => judged,
    }
}

fn verdict_with_room(ended: &Ended, timed_out: bool, limit: SignedDuration) -> Judged {
    match ended {
        Ended::Exited { code: 0 } => Judged::Pass,
        Ended::Exited { code } if COULD_NOT_RUN.contains(code) => Judged::NoVerdict {
            why: format!("could not run: exit {code}"),
        },
        Ended::Exited { code } => Judged::Fail {
            exit: Some(*code),
            why: format!("exit {code}"),
        },
        _ if timed_out => Judged::Fail {
            exit: None,
            why: crate::tools::past_its_limit(limit),
        },
        other => Judged::NoVerdict {
            why: other.to_string(),
        },
    }
}

enum PassedBefore {
    Step(i64),
    SessionRun(i64),
}

enum NotBuilt {
    Failed(Findings),
    NoVerdict {
        build: String,
        why: String,
        stopped: bool,
    },
}

#[derive(Serialize)]
struct MayChangeInput<'a> {
    may_change: &'a [String],
    base: &'a str,
    commit: &'a str,
}

#[derive(Serialize)]
struct CheckInput<'a> {
    name: &'a str,
    command: &'a [String],
    time_limit: SignedDuration,
    memory_max: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_needed: Option<u64>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    slots: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    reads: Option<&'a [String]>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    sees: &'a [String],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    uses: Vec<String>,
    commit: &'a str,
}

fn check_input<'a>(check: &'a RunCheck, commit: &'a str) -> CheckInput<'a> {
    CheckInput {
        uses: check
            .keyed
            .as_ref()
            .map_or_else(Vec::new, Keyed::used_names),
        name: &check.name,
        command: &check.command,
        time_limit: check.time_limit,
        memory_max: check.memory_max,
        memory_needed: check.memory_needed,
        slots: &check.slots,
        reads: check.keyed.as_ref().map(Keyed::patterns),
        sees: check.keyed.as_ref().map_or(&[], Keyed::seen),
        commit,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CheckRecord {
    #[serde(default)]
    pub(crate) check: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) files: Option<String>,
    #[serde(flatten)]
    pub(crate) judged: Judged,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) job: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reused_from: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reused_session_run: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) output_tail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) what_failed: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) diffed_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) key: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) outside: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) failures: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) stopped: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) ran_no_test: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) never_launched: Option<Box<MissingCheckProgram>>,
}

impl CheckRecord {
    pub(crate) fn of(
        check: &RunCheck,
        tree: String,
        judged: Judged,
        key: Option<String>,
    ) -> CheckRecord {
        CheckRecord {
            check: check.name.clone(),
            tree: Some(tree),
            files: None,
            judged,
            job: None,
            reused_from: None,
            reused_session_run: None,
            output_tail: None,
            what_failed: None,
            diffed_from: None,
            key,
            outside: Vec::new(),
            failures: None,
            stopped: false,
            ran_no_test: false,
            never_launched: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Judging {
    Gate,
    Landing,
}

impl Cx<'_> {
    pub fn check(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        checks: &[Check],
    ) -> Result<Verdict, Stop> {
        self.check_with(workspace, candidate, checks, Judging::Gate)
    }

    pub(crate) fn check_with(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        checks: &[Check],
        judging: Judging,
    ) -> Result<Verdict, Stop> {
        if checks.is_empty() {
            return Ok(Verdict::NoVerdict {
                check: String::new(),
                why: String::from(NO_CHECKS),
            });
        }
        self.gate_never_launched = None;
        let mut passed = Vec::new();
        let mut red_at_base = Vec::new();
        let mut fetched = judging == Judging::Landing;
        for check in checks {
            if self.next_check_is_fresh()? {
                if !fetched {
                    self.fetch_unless_the_remote_is_away();
                    fetched = true;
                }
                self.refuse_to_check_what_would_come_back(candidate.commit())?;
            }
            let record = match check {
                Check::Run(run) => self.check_until_it_runs(workspace, candidate, run)?,
                Check::MayChange(may_change) => {
                    self.check_what_changed(workspace, candidate, may_change)?
                }
            };
            match record.judged {
                Judged::Pass => passed.push(check.name().to_owned()),
                Judged::Fail { exit, ref why } => {
                    let findings = Findings {
                        check: check.name().to_owned(),
                        exit,
                        why: why.clone(),
                        what_failed: record.what_failed.clone(),
                        output_tail: record.output_tail.clone().unwrap_or_default(),
                    };
                    let Check::Run(run) = check else {
                        return Ok(Verdict::Fail(findings));
                    };
                    if judging == Judging::Landing || run.red_at_base.is_none() {
                        return Ok(Verdict::Fail(findings));
                    }
                    match self.red_at_base(workspace, candidate, run, &record, findings)? {
                        Ok(red) => {
                            passed.push(check.name().to_owned());
                            red_at_base.push(red);
                        }
                        Err(findings) => return Ok(Verdict::Fail(findings)),
                    }
                }
                Judged::NoVerdict { why } => {
                    self.gate_never_launched = record.never_launched.map(|missing| *missing);
                    return Ok(Verdict::NoVerdict {
                        check: check.name().to_owned(),
                        why,
                    });
                }
            }
        }
        Ok(Verdict::Pass(Checked {
            commit: candidate.commit().to_owned(),
            checks: passed,
            red_at_base,
        }))
    }

    pub(crate) fn check_by_running(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        check: &RunCheck,
    ) -> Result<CheckRecord, Stop> {
        if let Some(keyed) = &check.keyed {
            return self.check_in_own_tree(candidate, check, keyed);
        }
        self.check_in_workspace(workspace, candidate, check, BTreeMap::new())
    }

    pub(crate) fn check_the_base_of(
        &mut self,
        change: &Candidate,
        workspace: &Workspace,
        base: &Candidate,
        check: &RunCheck,
    ) -> Result<CheckRecord, Stop> {
        let base_of = (String::from(WF_BASE_OF), change.commit().to_owned());
        self.check_in_workspace(workspace, base, check, BTreeMap::from([base_of]))
    }

    fn check_in_workspace(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        check: &RunCheck,
        told: BTreeMap<String, String>,
    ) -> Result<CheckRecord, Stop> {
        let input = check_input(check, candidate.commit());
        self.step(CHECK_STEP, &input, |cx, in_flight| {
            cx.run_check(workspace, candidate, check, told, in_flight)
        })
    }

    pub(crate) fn check_in_own_tree(
        &mut self,
        candidate: &Candidate,
        check: &RunCheck,
        keyed: &Keyed,
    ) -> Result<CheckRecord, Stop> {
        let input = check_input(check, candidate.commit());
        if !keyed.used().is_empty() {
            crate::build::in_build_order(None, keyed.used())?;
            let reused = match self.next_step_is(CHECK_STEP, &input)? {
                Some(recorded) => recorded,
                None => {
                    self.unless_previewing_work(CHECK_STEP)?;
                    let key = self
                        .key_at(KeyOf::Check, &check.command, keyed, candidate.commit())?
                        .key;
                    self.passed_under(check, &key)?.is_some()
                }
            };
            if !reused {
                for build in keyed.used() {
                    if let Some(not_there) = self.used_not_there(candidate, build)? {
                        return self.step(CHECK_STEP, &input, |cx, _| {
                            cx.not_built(candidate, check, keyed, not_there)
                        });
                    }
                }
            }
        }
        self.step(CHECK_STEP, &input, |cx, in_flight| {
            cx.run_keyed(candidate, check, keyed, in_flight)
        })
    }

    fn used_not_there(
        &mut self,
        candidate: &Candidate,
        build: &Build,
    ) -> Result<Option<(NotBuilt, Option<String>)>, Stop> {
        let record = self.build_with_uses(candidate, build)?;
        let job = record
            .job()
            .map(|job| jobs::load_job(self.store.sql()?, jobs::JobId(job)).map_err(Error::from))
            .transpose()?;
        let stopped = job.as_ref().is_some_and(was_stopped);
        let ran_with = job.and_then(|job| job.spec.env_sha256);
        Ok(match Built::from(record) {
            Built::There(_) => None,
            Built::Failed(findings) => Some((NotBuilt::Failed(findings), ran_with)),
            Built::NoVerdict { build, why } => Some((
                NotBuilt::NoVerdict {
                    build,
                    why,
                    stopped,
                },
                ran_with,
            )),
        })
    }

    fn not_built(
        &mut self,
        candidate: &Candidate,
        check: &RunCheck,
        keyed: &Keyed,
        (not_there, ran_with): (NotBuilt, Option<String>),
    ) -> Result<CheckRecord, Stop> {
        let key = match &ran_with {
            Some(env_sha256) => self.key_at_with(
                KeyOf::Check,
                &check.command,
                keyed,
                candidate.commit(),
                env_sha256,
            )?,
            None => self.key_at(KeyOf::Check, &check.command, keyed, candidate.commit())?,
        }
        .key;
        let tree = self.tree_of(candidate.commit())?;
        let record = match not_there {
            NotBuilt::Failed(findings) => CheckRecord {
                output_tail: Some(findings.output_tail),
                what_failed: findings.what_failed,
                ..CheckRecord::of(
                    check,
                    tree,
                    Judged::Fail {
                        exit: findings.exit,
                        why: format!(
                            "the build {} it uses failed: {}",
                            findings.check, findings.why
                        ),
                    },
                    Some(key),
                )
            },
            NotBuilt::NoVerdict {
                build,
                why,
                stopped,
            } => CheckRecord {
                stopped,
                ..CheckRecord::of(
                    check,
                    tree,
                    Judged::NoVerdict {
                        why: format!("the build {build} it uses gave no verdict: {why}"),
                    },
                    Some(key),
                )
            },
        };
        self.log_check(&check.name, &record, 0);
        Ok(record)
    }

    pub(crate) fn check_what_changed(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        may_change: &MayChange,
    ) -> Result<CheckRecord, Stop> {
        let input = MayChangeInput {
            may_change: may_change.patterns(),
            base: &workspace.base,
            commit: candidate.commit(),
        };
        self.step(CHECK_STEP, &input, |cx, _| {
            let diffed_from = cx.own_changes_start(&workspace.base, candidate.commit())?;
            let changed = cx.changed_by_the_unit(&diffed_from, candidate.commit())?;
            let record = CheckRecord {
                check: String::from(MAY_CHANGE_CHECK),
                tree: Some(cx.tree_of(candidate.commit())?),
                diffed_from: Some(diffed_from),
                ..judge_changes(may_change, &changed)
            };
            cx.log_check(MAY_CHANGE_CHECK, &record, 0);
            Ok(record)
        })
    }

    pub(crate) fn own_changes_start(&self, base: &str, commit: &str) -> Result<String, Error> {
        Ok(self
            .repo
            .own_changes_start_with(&self.git(), base, commit)?)
    }

    fn run_check(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        check: &RunCheck,
        told: BTreeMap<String, String>,
        in_flight: InFlight,
    ) -> Result<CheckRecord, Stop> {
        let (job, files) = match self.found_by_tag(in_flight.seq)? {
            Some(job) => (job, None),
            None => {
                let tree = self.tree_of(candidate.commit())?;
                let files = match self.files_at_candidate(workspace, candidate, &tree)? {
                    Ok(files) => files,
                    Err(why) => {
                        let record = CheckRecord::of(check, tree, Judged::NoVerdict { why }, None);
                        self.log_check(&check.name, &record, 0);
                        return Ok(record);
                    }
                };
                if let Some(passed) = self.passed_before(check, candidate, &tree)? {
                    return Ok(self.reused(check, candidate, tree, passed));
                }
                let job = self.launch(
                    in_flight.seq,
                    Launch {
                        sandbox: None,
                        command: check.job_command(self.gh())?,
                        dir: &workspace.path,
                        env: self.whose_job().into_iter().chain(told).collect(),
                        memory_max: check.memory_max,
                        memory_needed: check.memory_needed,
                        slots: check.slots.clone(),
                        merge_check: self.lands_for_every_lane(),
                    },
                )?;
                (job, hold_submodules(&files).then_some(files))
            }
        };
        let waited = self.wait(job.id, check.time_limit, None)?;
        let never_launched = self.never_launched(check, &waited.job)?;
        let trees = self.hold_tree_while_claimed()?;
        self.git()
            .restore(&workspace.path, candidate.commit())
            .map_err(Error::from)?;
        drop(trees);
        crate::posts_status::check_sign_in(&waited.job)?;
        let tree = self.tree_of(candidate.commit())?;
        let this_run = NotOnRecordYet {
            job: &waited.job,
            files: files.as_deref().unwrap_or(&tree),
        };
        let record = self.record_of(check, tree.clone(), &waited, never_launched, None)?;
        Ok(CheckRecord {
            what_failed: self.unsteady_noted(check, &record, this_run)?,
            files,
            ..record
        })
    }

    pub(crate) fn unsteady_noted(
        &mut self,
        check: &RunCheck,
        record: &CheckRecord,
        this_run: NotOnRecordYet<'_>,
    ) -> Result<Option<Box<str>>, Error> {
        let output = &this_run.job.spec.output;
        let unsteady = unsteady_among(self.store, check, &record.judged, output, Some(this_run));
        if unsteady.is_empty() {
            return Ok(record.what_failed.clone());
        }
        failures_shown(&record.judged, output, &unsteady)
    }

    fn files_at_candidate(
        &self,
        workspace: &Workspace,
        candidate: &Candidate,
        tree: &str,
    ) -> Result<Result<String, String>, Error> {
        let git = self.git();
        let path = &workspace.path;
        let to_ask = [
            "rev-parse",
            "HEAD",
            "--path-format=absolute",
            "--git-path",
            "index",
        ];
        let answer = git.run(path, &to_ask)?;
        let (head, index) = answer.split_once('\n').unwrap_or((&answer, ""));
        if head != candidate.commit() {
            return Ok(Err(String::from(NOT_AT_CANDIDATE)));
        }
        let clean = git.is_clean(path)?;
        if !may_list_a_submodule(Path::new(index), tree.len() / 2)? {
            return Ok(if clean {
                Ok(tree.to_owned())
            } else {
                Err(String::from(NOT_AT_CANDIDATE))
            });
        }
        let files = match files_as_they_stand(path, &format!("gate-{}", self.unit.id)) {
            Ok(files) => files,
            Err(error) => {
                return Ok(Err(format!(
                    "{NOT_AT_CANDIDATE}, as far as wf can tell: its files cannot be read: {error}"
                )));
            }
        };
        if !a_commit_can_hold(&files) {
            let edited: Vec<String> = submodules_of(&files).edited.into_iter().collect();
            return Ok(Err(format!(
                "{NOT_AT_CANDIDATE}: these submodules hold changed or new files, which no commit of this repository holds: {}",
                edited.join(", ")
            )));
        }
        if !clean || git_tree_of(&files) != tree {
            return Ok(Err(String::from(NOT_AT_CANDIDATE)));
        }
        Ok(Ok(files))
    }

    pub(crate) fn record_of(
        &self,
        check: &RunCheck,
        tree: String,
        waited: &Waited,
        never_launched: Option<MissingCheckProgram>,
        key: Option<String>,
    ) -> Result<CheckRecord, Stop> {
        let ending = ending_of(&waited.job);
        let judged = verdict_of(&ending, waited.timed_out(), check.time_limit);
        let judged = if key.is_some() {
            fenced_verdict(&waited.job.spec, &ending.ended, judged)?
        } else {
            judged
        };
        let judged = match (&never_launched, judged) {
            (Some(missing), Judged::Fail { why, .. } | Judged::NoVerdict { why }) => {
                Judged::NoVerdict {
                    why: format!("{missing} ({why})"),
                }
            }
            (_, judged) => judged,
        };
        let (judged, tests_ran) = check.judged_by_tests_ran(judged, &waited.job.spec.output)?;
        let output_tail = match judged {
            Judged::Fail { .. } => Some(output_tail(&waited.job.spec.output)?),
            _ => None,
        };
        let what_failed = failures_shown(&judged, &waited.job.spec.output, &[])?;
        let failures = match (&judged, check.failure_names()) {
            (Judged::Fail { .. }, Some(names)) => {
                Some(failures_in(names, &waited.job.spec.output)?)
            }
            _ => None,
        };
        let record = CheckRecord {
            job: Some(waited.job.id.0),
            output_tail,
            what_failed,
            failures,
            ran_no_test: tests_ran == TestsRan::NotOne,
            stopped: !waited.timed_out() && was_stopped(&waited.job),
            never_launched: never_launched.map(Box::new),
            ..CheckRecord::of(check, tree, judged, key)
        };
        self.log_check(&check.name, &record, run_ms(&waited.job));
        Ok(record)
    }

    pub(crate) fn tree_of(&self, commit: &str) -> Result<String, Error> {
        Ok(self.git().run(
            &self.repo.root,
            &["rev-parse", &format!("{commit}^{{tree}}")],
        )?)
    }

    pub(crate) fn whose_job(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                String::from(WF_STATE_DIR),
                self.state_dir.to_string_lossy().into_owned(),
            ),
            (String::from(WF_UNIT), self.unit.id.to_string()),
            (String::from(WF_ATTEMPT), self.attempt.to_string()),
        ])
    }

    fn reused(
        &self,
        check: &RunCheck,
        candidate: &Candidate,
        tree: String,
        passed: PassedBefore,
    ) -> CheckRecord {
        let (from_effect, from_session_run) = match passed {
            PassedBefore::Step(effect) => (Some(effect), None),
            PassedBefore::SessionRun(job) => (None, Some(job)),
        };
        tracing::info!(
            name: "check.reused",
            unit = self.unit.id.0,
            attempt = self.attempt,
            check = check.name,
            commit = candidate.commit(),
            tree,
            from_effect,
            from_session_run,
            "check.reused"
        );
        CheckRecord {
            reused_from: from_effect,
            reused_session_run: from_session_run,
            ..CheckRecord::of(check, tree, Judged::Pass, None)
        }
    }

    fn passed_before(
        &mut self,
        check: &RunCheck,
        candidate: &Candidate,
        tree: &str,
    ) -> Result<Option<PassedBefore>, Error> {
        let on_these_files = VerdictsOnFiles::of(self.store, check, OnFiles::Commit(tree))?;
        let last_failed_at = on_these_files.last_failed_at();
        if let Some(effect) = self.passed_on_commit(check, candidate, last_failed_at)? {
            return Ok(Some(PassedBefore::Step(effect)));
        }
        Ok(on_these_files
            .session_pass_for_gate(self.unit.id, check)
            .map(|job| PassedBefore::SessionRun(job.0)))
    }

    fn passed_on_commit(
        &self,
        check: &RunCheck,
        candidate: &Candidate,
        last_failed_at: Option<Timestamp>,
    ) -> Result<Option<i64>, Error> {
        let rows: Vec<(i64, String, String)> = self
            .store
            .sql()?
            .prepare(
                "SELECT effect.id, effect.input, effect.result
                 FROM check_run JOIN effect ON effect.id = check_run.effect
                   LEFT JOIN job ON job.id = json_extract(effect.result, '$.job')
                 WHERE check_run.unit = ?1
                   AND (?2 IS NULL
                     OR (check_run.reused_from IS NULL AND check_run.reused_session_run IS NULL
                       AND COALESCE(job.ended_at, effect.ended_at) > ?2))
                 ORDER BY effect.id",
            )?
            .query_map(
                params![
                    self.unit.id.0,
                    last_failed_at.map(Timestamp::as_millisecond)
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?
            .collect::<Result<_, _>>()?;
        let command = serde_json::to_value(&check.command)?;
        for (id, input, result) in rows {
            let input: Value = serde_json::from_str(&input).map_err(|_| Error::Corrupt {
                effect: id,
                column: "input",
                value: input.clone(),
            })?;
            let same = input["name"] == check.name.as_str()
                && input["command"] == command
                && input["commit"] == candidate.commit();
            let passed = serde_json::from_str::<CheckRecord>(&result)
                .is_ok_and(|record| record.judged == Judged::Pass);
            if same && passed && self.pass_counts_for(check, id)? {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    pub(crate) fn log_check(&self, check: &str, record: &CheckRecord, run_ms: i64) {
        tracing::info!(
            name: "check.ended",
            unit = self.unit.id.0,
            attempt = self.attempt,
            check,
            verdict = record.judged.name(),
            job = record.job,
            run_ms,
            "check.ended"
        );
    }
}

pub(crate) fn limit_ms(limit: SignedDuration) -> i64 {
    i64::try_from(limit.as_millis()).unwrap_or(i64::MAX)
}

pub(crate) fn memory_cap(memory_max: Option<u64>) -> Option<i64> {
    memory_max.and_then(|max| i64::try_from(max).ok())
}

pub fn outside_what_it_may_change(outside: &[&str]) -> String {
    format!(
        "changed files outside what this unit may change: {}. Undo those changes, or if the unit really needs them, say so with `submit --outcome needs` so it can be split",
        outside.join(", ")
    )
}

fn judge_changes(may_change: &MayChange, changed: &[String]) -> CheckRecord {
    let outside = may_change.outside(changed);
    if outside.is_empty() {
        return CheckRecord {
            check: String::new(),
            tree: None,
            files: None,
            judged: Judged::Pass,
            job: None,
            reused_from: None,
            reused_session_run: None,
            output_tail: None,
            what_failed: None,
            diffed_from: None,
            outside: Vec::new(),
            key: None,
            failures: None,
            stopped: false,
            ran_no_test: false,
            never_launched: None,
        };
    }
    let mut listed = String::from("Changed outside what this unit may change:\n");
    for path in &outside {
        listed.push_str(&format!("  {path}\n"));
    }
    listed.push_str("This unit may change only:\n");
    for pattern in may_change.patterns() {
        listed.push_str(&format!("  {pattern}\n"));
    }
    CheckRecord {
        check: String::new(),
        tree: None,
        files: None,
        judged: Judged::Fail {
            exit: None,
            why: outside_what_it_may_change(&outside),
        },
        job: None,
        reused_from: None,
        reused_session_run: None,
        output_tail: Some(listed),
        what_failed: None,
        diffed_from: None,
        key: None,
        outside: outside.iter().map(|path| String::from(*path)).collect(),
        failures: None,
        stopped: false,
        ran_no_test: false,
        never_launched: None,
    }
}

fn failures_in(names: &FailureNames, path: &Path) -> Result<Vec<String>, Error> {
    let io = |source| Error::Io {
        what: "read",
        path: path.to_path_buf(),
        source,
    };
    match std::fs::File::open(path) {
        Ok(file) => names.named_in(std::io::BufReader::new(file)).map_err(io),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(io(error)),
    }
}

pub fn output_tail(path: &Path) -> Result<String, Error> {
    let io = |source| Error::Io {
        what: "read",
        path: path.to_path_buf(),
        source,
    };
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(io(error)),
    };
    let length = file.metadata().map_err(io)?.len();
    shown_at_the_end(&mut file, length, OUTPUT_TAIL_BYTES).map_err(io)
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;
    use jobs::{DiskSpace, Ended, Ending};

    use super::{CheckInput, DISK_WAS_FULL, Findings, Judged, MayChange, RunCheck, verdict_of};

    #[test]
    fn findings_read_as_the_check_why_it_failed_and_the_end_of_its_output_if_it_printed_any() {
        let findings = |output_tail: &str| Findings {
            check: String::from("suite"),
            exit: Some(1),
            why: String::from("exit 1"),
            what_failed: None,
            output_tail: output_tail.to_owned(),
        };
        for (output_tail, said) in [
            (
                "  a.txt: no title\nb.txt: no title\n\n",
                "the check suite failed (exit 1):\n  a.txt: no title\nb.txt: no title",
            ),
            ("", "the check suite failed (exit 1)."),
            ("\n \n", "the check suite failed (exit 1)."),
        ] {
            assert_eq!(findings(output_tail).to_string(), said, "{output_tail:?}");
        }
    }

    #[test]
    fn a_single_star_stays_in_its_directory_and_a_double_star_goes_deeper() {
        let may_change = MayChange::new(["src/toy/*.py", "fighters/zelda/**", "{a,b}.txt"])
            .unwrap_or_else(|error| unreachable!("{error}"));
        let table = [
            ("src/toy/clamp.py", true),
            ("src/toy/deep/clamp.py", false),
            ("src/toy.py", false),
            ("fighters/zelda/moves/up.json", true),
            ("fighters/link/moves/up.json", false),
            ("a.txt", true),
            ("b.txt", true),
            ("c.txt", false),
            ("tests/test_clamp.py", false),
        ];
        for (path, allowed) in table {
            assert_eq!(may_change.allows(path), allowed, "{path}");
        }
    }

    #[test]
    fn a_check_with_no_need_is_journaled_and_read_as_before_needs_existed() {
        let recorded_before =
            r#"{"name":"tests","command":["cargo","test"],"time_limit":"PT5M","memory_max":null}"#;
        let check: RunCheck = serde_json::from_str(recorded_before).unwrap();
        assert_eq!(check.memory_needed, None);
        assert_eq!(serde_json::to_string(&check).unwrap(), recorded_before);
        let input = CheckInput {
            name: &check.name,
            command: &check.command,
            time_limit: check.time_limit,
            memory_max: None,
            memory_needed: None,
            slots: &[],
            reads: None,
            sees: &[],
            uses: Vec::new(),
            commit: "abc",
        };
        assert_eq!(
            serde_json::to_string(&input).unwrap(),
            r#"{"name":"tests","command":["cargo","test"],"time_limit":"PT5M","memory_max":null,"commit":"abc"}"#,
            "{}",
            crate::journal::INPUT_PINNED
        );
    }

    #[test]
    fn only_a_passing_check_or_the_lander_reading_one_back_makes_a_checked() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut makers = std::collections::BTreeSet::new();
        let mut left = vec![src.clone()];
        while let Some(path) = left.pop() {
            if path.is_dir() {
                let inside = std::fs::read_dir(&path).unwrap();
                left.extend(inside.map(|entry| entry.unwrap().path()));
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let makes = text.lines().any(|line| {
                let line: String = line.chars().filter(|c| !c.is_whitespace()).collect();
                line.contains("Checked::of(")
                    || (line.contains("Checked{")
                        && !line.starts_with("pubstruct")
                        && !line.starts_with("impl")
                        && !line.contains("Checked{..}"))
            });
            if makes {
                let from_src = path.strip_prefix(&src).unwrap();
                makers.insert(from_src.to_string_lossy().into_owned());
            }
        }
        assert_eq!(
            makers,
            ["check.rs", "lander.rs"].map(String::from).into(),
            "a Checked is the only key to landing: make one only from a passing check (check.rs) or a candidate the gate passed (lander.rs), never from a Ran or anything else"
        );
    }

    #[test]
    fn every_ending_has_one_verdict() {
        let limit = SignedDuration::from_mins(5);
        let fail = |exit: Option<i32>, why: &str| Judged::Fail {
            exit,
            why: why.to_owned(),
        };
        let none = |why: &str| Judged::NoVerdict {
            why: why.to_owned(),
        };
        let lost = Ended::Lost {
            why: String::from("vanished"),
        };
        let table = [
            (Ended::Exited { code: 0 }, false, Judged::Pass),
            (Ended::Exited { code: 1 }, false, fail(Some(1), "exit 1")),
            (Ended::Exited { code: 2 }, false, fail(Some(2), "exit 2")),
            (
                Ended::Exited { code: 75 },
                false,
                none("could not run: exit 75"),
            ),
            (
                Ended::Exited { code: 126 },
                false,
                none("could not run: exit 126"),
            ),
            (
                Ended::Exited { code: 127 },
                false,
                none("could not run: exit 127"),
            ),
            (Ended::Stopped, true, fail(None, "ran past its limit of 5m")),
            (
                Ended::Signaled { signal: 9 },
                true,
                fail(None, "ran past its limit of 5m"),
            ),
            (Ended::Stopped, false, none("stopped")),
            (Ended::Signaled { signal: 9 }, false, none("signal 9")),
            (Ended::OutOfMemory, false, none("out of memory")),
            (lost.clone(), false, none("lost: vanished")),
            (Ended::Exited { code: 0 }, true, Judged::Pass),
        ];
        for (ended, timed_out, expected) in table {
            let with_room = Ending::from(ended);
            let ended = &with_room.ended;
            assert_eq!(
                verdict_of(&with_room, timed_out, limit),
                expected,
                "{ended} timed out {timed_out}"
            );
            let full_disk = DiskSpace::from(os::Disk {
                free: 1 << 30,
                total: 1000 << 30,
            });
            let expected = match expected {
                Judged::Fail { why, .. } => {
                    none(&format!("{why}, which {DISK_WAS_FULL}: {full_disk}"))
                }
                pass_or_none => pass_or_none,
            };
            let when_full = Ending {
                full_disk: Some(full_disk),
                ..with_room.clone()
            };
            assert_eq!(
                verdict_of(&when_full, timed_out, limit),
                expected,
                "{ended} timed out {timed_out} on a full disk"
            );
        }
    }
}
