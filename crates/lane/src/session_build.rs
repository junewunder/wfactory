use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jobs::{Job, JobId};
use machines::Machine;
use machines::entry::State;
use rusqlite::params;
use tracker::UnitId;

use crate::build::{
    Build, BuilderIs, Finishing, builder_of, finish_entry, launched_for_the_latest_claim,
};
use crate::check::{Judged, RunCheck, output_tail};
use crate::clock::Stopwatch;
use crate::command::Run;
use crate::entries::{self, Builder, EntryChange, change_entry, entry_of, take_entries};
use crate::finished_check::{FinishedCheck, Reuse};
use crate::git::Git;
use crate::how_it_goes::HowItGoes;
use crate::keyed::{
    KeyedPlace, Selected, Unreplaced, UsedKey, Walls, checkouts_of, key_of, made_for,
};
use crate::tests_ran::TestsRan;
use crate::tools::{
    Budget, CheckRun, CheckRunner, OwnTree, RunIn, SESSION_ACTOR, SessionScope, Unanswered,
    past_its_limit, resolve, runs_not_ended,
};
use crate::what_failed::shown_to_a_session;
use crate::{BUILDER_LOST, DEFAULT_GIT_LIMIT, Error, LANDER_HOLDER, PrepareTree};

pub const SESSION_MOVED_ON: &str =
    "the session that built it moved on to other files before the build was published";
pub(crate) const SESSION_BUILD_PLACE: &str = "session-build-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBuildTag {
    pub unit: UnitId,
    pub attempt: u32,
    pub effect: i64,
    pub key: String,
    pub run: u32,
}

impl SessionBuildTag {
    pub fn parse(tag: &str) -> Option<SessionBuildTag> {
        let rest = tag.strip_prefix('t')?;
        let (unit, rest) = rest.split_once(".a")?;
        let (attempt, rest) = rest.split_once(".e")?;
        let (effect, rest) = rest.split_once(".k")?;
        let (key, run) = rest.split_once(".r")?;
        Some(SessionBuildTag {
            unit: UnitId(unit.parse().ok()?),
            attempt: attempt.parse().ok()?,
            effect: effect.parse().ok()?,
            key: key.to_owned(),
            run: run.parse().ok()?,
        })
    }

    pub fn of_session(unit: UnitId, attempt: u32, effect: i64) -> String {
        format!("t{unit}.a{attempt}.e{effect}.k")
    }

    pub fn of_key(unit: UnitId, attempt: u32, effect: i64, key: &str) -> String {
        format!(
            "{}{key}.r",
            SessionBuildTag::of_session(unit, attempt, effect)
        )
    }
}

impl std::fmt::Display for SessionBuildTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}",
            SessionBuildTag::of_key(self.unit, self.attempt, self.effect, &self.key),
            self.run
        )
    }
}

pub(crate) fn session_build_place_name(unit: UnitId, attempt: u32, effect: i64) -> String {
    format!("{SESSION_BUILD_PLACE}t{unit}.a{attempt}.e{effect}")
}

pub(crate) fn session_build_place_of(name: &str) -> Option<(UnitId, u32, i64)> {
    let rest = name.strip_prefix(SESSION_BUILD_PLACE)?.strip_prefix('t')?;
    let (unit, rest) = rest.split_once(".a")?;
    let (attempt, effect) = rest.split_once(".e")?;
    Some((
        UnitId(unit.parse().ok()?),
        attempt.parse().ok()?,
        effect.parse().ok()?,
    ))
}

struct Wanted<'b> {
    build: &'b Build,
    key: String,
    uses: Vec<UsedKey>,
    selected: Selected,
    env_sha256: String,
}

pub(crate) enum Ready {
    Placed(Vec<(String, String)>),
    Answer(Box<CheckRun>),
}

enum Got {
    There,
    Answer(Box<CheckRun>),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct BuildsOfCalls {
    wanted: BTreeMap<u64, BTreeMap<String, Build>>,
    place_held_for: Option<String>,
}

impl BuildsOfCalls {
    fn wanted_as(&self, key: &str) -> Option<Build> {
        self.wanted.values().find_map(|keys| keys.get(key)).cloned()
    }
}

#[must_use]
struct WantsBuilds {
    unanswered: Unanswered,
    call: u64,
}

impl WantsBuilds {
    fn of(unanswered: &Unanswered, wanted: &BTreeMap<String, Wanted<'_>>) -> WantsBuilds {
        let keys = wanted
            .values()
            .map(|found| (found.key.clone(), found.build.clone()))
            .collect();
        let call = unanswered.with_builds(|builds| {
            let last = builds.wanted.last_key_value().map_or(0, |(call, _)| *call);
            builds.wanted.insert(last + 1, keys);
            last + 1
        });
        WantsBuilds {
            unanswered: unanswered.clone(),
            call,
        }
    }
}

impl Drop for WantsBuilds {
    fn drop(&mut self) {
        self.unanswered
            .with_builds(|builds| builds.wanted.remove(&self.call));
    }
}

#[must_use]
struct HoldsBuildPlace(Unanswered);

impl HoldsBuildPlace {
    fn unless_held(unanswered: &Unanswered, build: &str) -> Result<HoldsBuildPlace, String> {
        unanswered.with_builds(|builds| match &builds.place_held_for {
            Some(other) => Err(other.clone()),
            None => {
                builds.place_held_for = Some(build.to_owned());
                Ok(HoldsBuildPlace(unanswered.clone()))
            }
        })
    }
}

impl Drop for HoldsBuildPlace {
    fn drop(&mut self) {
        self.0.with_builds(|builds| builds.place_held_for = None);
    }
}

impl Got {
    fn answer(run: CheckRun) -> Got {
        Got::Answer(Box::new(run))
    }
}

struct Building<'a, 'b> {
    check: &'a RunCheck,
    wanted: &'a BTreeMap<String, Wanted<'b>>,
    place: KeyedPlace,
    budget: Budget,
}

impl SessionScope {
    fn holder(&self) -> &str {
        self.unit.holder.as_deref().unwrap_or(LANDER_HOLDER)
    }

    pub(crate) fn builds_for(
        &self,
        runner: &mut CheckRunner<'_>,
        check: &RunCheck,
        budget: Budget,
        unanswered: &mut Unanswered,
    ) -> Result<Ready, Error> {
        let Some(keyed) = &check.keyed else {
            return Ok(Ready::Placed(Vec::new()));
        };
        crate::build::in_build_order(None, keyed.used())?;
        let place = KeyedPlace::of(
            runner.state_dir,
            &session_build_place_name(self.unit.id, self.attempt, self.effect),
            self.holder(),
        );
        let mut wanted = BTreeMap::new();
        for build in keyed.used() {
            self.want(runner, &place, build, &mut wanted)?;
        }
        let _wants = WantsBuilds::of(unanswered, &wanted);
        self.settle_own_builds(runner, unanswered, None)?;
        let building = Building {
            check,
            wanted: &wanted,
            place,
            budget,
        };
        for build in keyed.used() {
            if let Got::Answer(answer) = self.got(runner, &building, build, unanswered)? {
                return Ok(Ready::Answer(answer));
            }
        }
        Ok(Ready::Placed(
            keyed
                .used()
                .iter()
                .map(|build| (build.name.clone(), wanted[&build.name].key.clone()))
                .collect(),
        ))
    }

    fn want<'b>(
        &self,
        runner: &CheckRunner<'_>,
        place: &KeyedPlace,
        build: &'b Build,
        wanted: &mut BTreeMap<String, Wanted<'b>>,
    ) -> Result<String, Error> {
        if let Some(found) = wanted.get(&build.name) {
            return Ok(found.key.clone());
        }
        let mut uses = Vec::new();
        for used in build.keyed.used() {
            uses.push(UsedKey {
                name: used.name.clone(),
                key: self.want(runner, place, used, wanted)?,
            });
        }
        let selected = place.select_as_it_stands(
            &Unreplaced(Git::limited_to(DEFAULT_GIT_LIMIT)),
            &self.workspace,
            &build.keyed,
        )?;
        let env_sha256 = jobs::env_sha256(runner.passed_env);
        let key = key_of(
            build.key_of(),
            &build.command,
            &selected.reads_tree,
            &env_sha256,
            build.keyed.seen(),
            &uses,
        )?;
        wanted.insert(
            build.name.clone(),
            Wanted {
                build,
                key: key.clone(),
                uses,
                selected,
                env_sha256,
            },
        );
        Ok(key)
    }

    fn newest_run(&self, runner: &mut CheckRunner<'_>, key: &str) -> Result<Option<Job>, Error> {
        Ok(runner
            .jobs()
            .tagged_from(&SessionBuildTag::of_key(
                self.unit.id,
                self.attempt,
                self.effect,
                key,
            ))?
            .pop())
    }

    fn job_of_its_claim(
        &self,
        runner: &mut CheckRunner<'_>,
        key: &str,
    ) -> Result<Option<Job>, Error> {
        let now = runner.clock.now();
        let newest = self.newest_run(runner, key)?;
        let found = launched_for_the_latest_claim(runner.store, key, newest)?;
        Ok(found
            .map(|job| runner.jobs().observe(job.id, now))
            .transpose()?)
    }

    fn settle_own_builds(
        &self,
        runner: &mut CheckRunner<'_>,
        unanswered: &Unanswered,
        launching: Option<&str>,
    ) -> Result<(), Error> {
        let held: Vec<String> = runner
            .store
            .sql()?
            .prepare("SELECT key FROM cache_entry WHERE builder = ?1 AND state = 'building'")?
            .query_map(params![self.effect], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for key in held
            .into_iter()
            .filter(|key| Some(key.as_str()) != launching)
        {
            let job = self.job_of_its_claim(runner, &key)?;
            if job.as_ref().is_some_and(|job| !job.state.is_final()) {
                continue;
            }
            let still_wanted = unanswered.with_builds(|builds| builds.wanted_as(&key));
            let now = runner.clock.now();
            match (job, still_wanted) {
                (Some(job), Some(build)) => {
                    finish_entry(
                        runner.store,
                        runner.state_dir,
                        &Finishing {
                            key: &key,
                            builder: self.effect,
                            job: &job,
                            build: &build,
                        },
                        now,
                    )?;
                }
                (None, Some(_)) => {}
                (_, None) => {
                    let mut change = runner.store.change()?;
                    change_entry(
                        &mut change,
                        &key,
                        EntryChange::Fail {
                            by: Builder::Step(self.effect),
                        },
                        SESSION_MOVED_ON,
                        now,
                    )?;
                    change.commit()?;
                }
            }
        }
        Ok(())
    }

    fn got(
        &self,
        runner: &mut CheckRunner<'_>,
        building: &Building<'_, '_>,
        build: &Build,
        unanswered: &mut Unanswered,
    ) -> Result<Got, Error> {
        let key = building.wanted[&build.name].key.clone();
        if entries::state_of(runner.store.sql()?, &key)? != State::Published {
            for used in build.keyed.used() {
                if let Got::Answer(answer) = self.got(runner, building, used, unanswered)? {
                    return Ok(Got::Answer(answer));
                }
            }
        }
        loop {
            self.still_open(runner.store)?;
            let now = runner.clock.now();
            let row = entry_of(runner.store.sql()?, &key)?;
            match row.map(|row| (row.state, row.builder)) {
                Some((State::Published, _)) => return Ok(Got::There),
                Some((State::Building, Some(Builder::Step(builder)))) if builder == self.effect => {
                    match self.job_of_its_claim(runner, &key)? {
                        Some(job) => {
                            let followed = (build, key.as_str(), &job);
                            if let Some(got) =
                                self.follow_build(runner, building, followed, unanswered)?
                            {
                                return Ok(got);
                            }
                        }
                        None => {
                            if let Some(got) =
                                self.launch_build(runner, building, (build, &key), unanswered)?
                            {
                                return Ok(got);
                            }
                        }
                    }
                }
                Some((State::Building, Some(builder))) => {
                    match builder_of(
                        runner.store,
                        runner.os,
                        runner.state_dir,
                        &key,
                        &builder,
                        now,
                    )? {
                        BuilderIs::Writing { pid } => {
                            let left = building.budget.left(runner.clock);
                            if left.is_zero() {
                                return Ok(Got::answer(CheckRun::WaitingForBuild {
                                    check: building.check.name.clone(),
                                    build: build.name.clone(),
                                    by: WrittenBy::Process(pid),
                                }));
                            }
                            runner.clock.sleep(runner.poll.min(left));
                        }
                        BuilderIs::Working(job) => {
                            if let Some(job) = &job {
                                runner.jobs().refuse_one_under_another_runner(job)?;
                            }
                            if job.as_ref().is_none_or(|job| job.state.is_final()) {
                                crate::work::expire_claims_of_gone_holders(
                                    runner.store,
                                    runner.state_dir,
                                    runner.max_attempts,
                                    now,
                                )?;
                            }
                            let left = building.budget.left(runner.clock);
                            if left.is_zero() {
                                return Ok(Got::answer(CheckRun::WaitingForBuild {
                                    check: building.check.name.clone(),
                                    build: build.name.clone(),
                                    by: WrittenBy::of_step(job.as_ref()),
                                }));
                            }
                            runner.clock.sleep(runner.poll.min(left));
                        }
                        BuilderIs::Ended { step, job } => {
                            finish_entry(
                                runner.store,
                                runner.state_dir,
                                &Finishing {
                                    key: &key,
                                    builder: step,
                                    job: &job,
                                    build,
                                },
                                now,
                            )?;
                        }
                        BuilderIs::Lost => {
                            let mut change = runner.store.change()?;
                            change_entry(
                                &mut change,
                                &key,
                                EntryChange::BuilderLost {
                                    of: builder.clone(),
                                },
                                BUILDER_LOST,
                                now,
                            )?;
                            change.commit()?;
                        }
                    }
                }
                _ => {
                    let mut change = runner.store.change()?;
                    crate::tools::fence_step(change.sql(), self.unit.id, self.attempt)?;
                    let found = &building.wanted[&build.name];
                    cache::record_inputs(
                        &change,
                        &key,
                        &crate::build::recorded_of(
                            build,
                            &found.selected.reads_tree,
                            &found.env_sha256,
                            &found.uses,
                        )?,
                    )?;
                    let claimed = change_entry(
                        &mut change,
                        &key,
                        EntryChange::Claim {
                            by: Builder::Step(self.effect),
                        },
                        "",
                        now,
                    )?;
                    change.commit()?;
                    if claimed.is_some()
                        && let Some(got) =
                            self.launch_build(runner, building, (build, &key), unanswered)?
                    {
                        return Ok(got);
                    }
                }
            }
        }
    }

    fn launch_build(
        &self,
        runner: &mut CheckRunner<'_>,
        building: &Building<'_, '_>,
        (build, key): (&Build, &str),
        unanswered: &mut Unanswered,
    ) -> Result<Option<Got>, Error> {
        let held = match HoldsBuildPlace::unless_held(unanswered, &build.name) {
            Ok(held) => held,
            Err(starting) => {
                let left = building.budget.left(runner.clock);
                if left.is_zero() {
                    return Ok(Some(Got::answer(CheckRun::WaitingForBuildPlace {
                        check: building.check.name.clone(),
                        build: starting,
                    })));
                }
                runner.clock.sleep(runner.poll.min(left));
                return Ok(None);
            }
        };
        let place = &building.place;
        let tree = resolve(place.tree())?;
        let kept = resolve(place.kept().to_path_buf())?;
        let prefix = SessionBuildTag::of_key(self.unit.id, self.attempt, self.effect, key);
        if let Some(still) = runs_not_ended(runner, &prefix, (&tree, &kept), building.budget)? {
            return Ok(Some(Got::answer(CheckRun::WaitingForKept {
                check: building.check.name.clone(),
                job: still.id,
                kept,
            })));
        }
        self.settle_own_builds(runner, unanswered, Some(key))?;
        let found = &building.wanted[&build.name];
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let sandbox = crate::keyed::sandbox_of(
            &build.keyed,
            &Walls {
                state_dir: runner.state_dir,
                checkouts: &checkouts_of(&git, runner.state_dir, &self.workspace)?,
                tree: &tree,
                kept: &kept,
            },
        )
        .map_err(|why| Error::CannotFence { why })?;
        let now = runner.clock.now();
        let uses: Vec<(&str, &str)> = found
            .uses
            .iter()
            .map(|used| (used.name.as_str(), used.key.as_str()))
            .collect();
        let run = self.newest_run(runner, key)?.map_or(1, |job| {
            job.tag
                .as_deref()
                .and_then(SessionBuildTag::parse)
                .map_or(1, |tag| tag.run + 1)
        });
        let tag = SessionBuildTag {
            unit: self.unit.id,
            attempt: self.attempt,
            effect: self.effect,
            key: key.to_owned(),
            run,
        };
        let store: &store::Store = runner.store;
        let state_dir = runner.state_dir;
        let written = place.check_out_with(
            &Unreplaced(git),
            &self.workspace,
            &found.selected,
            &tag.to_string(),
            |tree, held| {
                take_entries(store, state_dir, &uses, held, tree, now).map_err(Error::from)
            },
            now,
        )?;
        let tree = match written {
            Ok(tree) => tree,
            Err(why) => {
                place.remove_tree()?;
                self.fail_own(runner, key, &why)?;
                return Ok(Some(Got::answer(CheckRun::NotRun {
                    check: building.check.name.clone(),
                    why: format!("the build {} it uses gave no verdict: {why}", build.name),
                })));
            }
        };
        self.prepared(runner, &tree, &kept)?;
        let job = match self.start_run(
            runner,
            &Run::from(build),
            tag.to_string(),
            building.budget,
            RunIn::Fenced(OwnTree { tree, sandbox }),
        )? {
            Ok(job) => job,
            Err(no_room) => {
                return Ok(Some(Got::answer(CheckRun::WaitingForRoom {
                    check: building.check.name.clone(),
                    no_room,
                })));
            }
        };
        drop(held);
        tracing::info!(
            name: "build.started",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect = self.effect,
            build = build.name,
            key,
            job = job.id.0,
            "build.started"
        );
        self.follow_build(runner, building, (build, key, &job), unanswered)
    }

    pub(crate) fn prepared(
        &self,
        runner: &CheckRunner<'_>,
        tree: &Path,
        kept: &Path,
    ) -> Result<(), Error> {
        prepare_tree(runner, &self.workspace, tree, kept)
    }

    fn fail_own(&self, runner: &mut CheckRunner<'_>, key: &str, why: &str) -> Result<(), Error> {
        let now = runner.clock.now();
        let mut change = runner.store.change()?;
        change_entry(
            &mut change,
            key,
            EntryChange::Fail {
                by: Builder::Step(self.effect),
            },
            why,
            now,
        )?;
        change.commit()?;
        Ok(())
    }

    fn follow_build(
        &self,
        runner: &mut CheckRunner<'_>,
        building: &Building<'_, '_>,
        (build, key, job): (&Build, &str, &Job),
        unanswered: &mut Unanswered,
    ) -> Result<Option<Got>, Error> {
        let watch = Stopwatch::of_a_job(runner.clock, runner.os, job);
        loop {
            let now = runner.clock.now();
            let job = runner.jobs().observe(job.id, now)?;
            if job.state.is_final() {
                let judged = finish_entry(
                    runner.store,
                    runner.state_dir,
                    &Finishing {
                        key,
                        builder: self.effect,
                        job: &job,
                        build,
                    },
                    now,
                )?;
                let is_its_tree = made_for(&job.spec.dir)? == job.tag;
                if is_its_tree && let Err(error) = building.place.remove_tree() {
                    tracing::warn!(name: "build.tree_kept", unit = self.unit.id.0, attempt = self.attempt, build = build.name, why = %error, "build.tree_kept");
                }
                tracing::info!(
                    name: "build.ended",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    effect = self.effect,
                    build = build.name,
                    key,
                    verdict = judged.name(),
                    job = job.id.0,
                    "build.ended"
                );
                let is_there = entries::state_of(runner.store.sql()?, key)? == State::Published;
                return Ok(match judged {
                    Judged::Pass => is_there.then_some(Got::There),
                    judged => Some(Got::answer(build_ended(
                        building.check,
                        build,
                        &job,
                        judged,
                    )?)),
                });
            }
            runner.jobs().refuse_one_under_another_runner(&job)?;
            let ran = watch.elapsed(runner.clock);
            if job.state != machines::job::State::Stopping && ran > build.time_limit {
                runner.jobs().stop_past_limit(
                    job.id,
                    SESSION_ACTOR,
                    &past_its_limit(build.time_limit),
                    build.time_limit,
                    now,
                )?;
            }
            let left = building.budget.left(runner.clock);
            if left.is_zero() {
                return Ok(Some(Got::answer(CheckRun::Building {
                    check: building.check.name.clone(),
                    build: build.name.clone(),
                    job: job.id,
                    since: job.launched_at,
                    ran,
                    time_limit: build.time_limit,
                    output: job.spec.output.clone(),
                    output_tail: output_tail(&job.spec.output)?,
                    goes: Box::new(HowItGoes::look(runner, &job, unanswered)?),
                })));
            }
            runner.clock.sleep(runner.poll.min(left));
        }
    }
}

fn build_ended(
    check: &RunCheck,
    build: &Build,
    job: &Job,
    judged: Judged,
) -> Result<CheckRun, Error> {
    let judged = match judged {
        Judged::Fail { exit, why } => Judged::Fail {
            exit,
            why: format!("the build {} it uses failed: {why}", build.name),
        },
        Judged::NoVerdict { why } => Judged::NoVerdict {
            why: format!("the build {} it uses gave no verdict: {why}", build.name),
        },
        Judged::Pass => Judged::Pass,
    };
    Ok(CheckRun::Ended(FinishedCheck {
        check: check.name.clone(),
        tests_ran: TestsRan::NotAsked,
        target: None,
        job: job.id,
        what_failed: shown_to_a_session(judged == Judged::Pass, &job.spec.output)?,
        unsteady: Vec::new(),
        judged,
        ran: job.ran().unwrap_or_default(),
        output: job.spec.output.clone(),
        output_tail: output_tail(&job.spec.output)?,
        reuse: Some(Reuse::AdvisoryOnly),
        changed_since: None,
        fix: None,
        shared: None,
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrittenBy {
    Job(JobId),
    StepAfterItsJob(JobId),
    StepNotStarted,
    Process(u32),
}

impl WrittenBy {
    pub(crate) fn of_step(job: Option<&Job>) -> WrittenBy {
        WrittenBy::of_step_job(job.map(|job| (job.id, job.state.is_final())))
    }

    fn of_step_job(job: Option<(JobId, bool)>) -> WrittenBy {
        match job {
            None => WrittenBy::StepNotStarted,
            Some((job, false)) => WrittenBy::Job(job),
            Some((job, true)) => WrittenBy::StepAfterItsJob(job),
        }
    }

    pub fn job(self) -> Option<JobId> {
        match self {
            WrittenBy::Job(job) | WrittenBy::StepAfterItsJob(job) => Some(job),
            WrittenBy::StepNotStarted | WrittenBy::Process(_) => None,
        }
    }
}

impl std::fmt::Display for WrittenBy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WrittenBy::Job(job) => write!(f, "job {job}"),
            WrittenBy::StepAfterItsJob(job) => {
                write!(
                    f,
                    "a step whose job {job} has ended and that has yet to publish it"
                )
            }
            WrittenBy::StepNotStarted => f.write_str("a step that has not started its job yet"),
            WrittenBy::Process(pid) => {
                write!(f, "process {pid}, which writes it through the cache")
            }
        }
    }
}

pub(crate) fn prepare_tree(
    runner: &CheckRunner<'_>,
    work_tree: &Path,
    tree: &Path,
    kept: &Path,
) -> Result<(), Error> {
    std::fs::create_dir_all(kept).map_err(|source| Error::Io {
        what: "create",
        path: kept.to_path_buf(),
        source,
    })?;
    let Some(prepare) = runner.prepare else {
        return Ok(());
    };
    let git = Git::limited_to(DEFAULT_GIT_LIMIT);
    let common = git.run(
        work_tree,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let checkout = Path::new(&common)
        .parent()
        .map_or_else(|| PathBuf::from(&common), Path::to_path_buf);
    prepare(&PrepareTree {
        checkout: &checkout,
        tree,
        kept,
    })
    .map_err(|why| Error::PrepareFailed {
        tree: tree.to_path_buf(),
        why,
    })
}

#[cfg(test)]
mod tests {
    use jobs::JobId;

    use super::WrittenBy;

    #[test]
    fn a_step_whose_job_has_ended_is_not_said_to_be_writing_in_that_job() {
        assert_eq!(WrittenBy::of_step_job(None), WrittenBy::StepNotStarted);
        assert_eq!(
            WrittenBy::of_step_job(Some((JobId(4), false))).to_string(),
            "job 4"
        );
        assert_eq!(
            WrittenBy::of_step_job(Some((JobId(4), true))).to_string(),
            "a step whose job 4 has ended and that has yet to publish it"
        );
    }
}
