use cache::{Input, InputKind, Recorded};
use jiff::{SignedDuration, Timestamp};
use jobs::{Job, Jobs};
use machines::Machine;
use machines::entry::State;
use os::Os;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use store::Store;
use tracker::{Tracker, UnitId};

use crate::check::{Findings, Globs, Judged, fenced_verdict, output_tail, verdict_of};
use crate::command::Run;
use crate::entries::{
    Builder, Entries, EntryChange, Holds, Lock, Paths, change_entry, entry_of, last_claimed_at,
    state_of, take_entries_resuming, used,
};
use crate::journal::InFlight;
use crate::keyed::{KeyOf, Keyed, Keying, TreeLock, UsedKey, hold_tree, made_for};
use crate::session::Candidate;
use crate::session_build::{SessionBuildTag, WrittenBy};
use crate::submit::Submitter;
use crate::wait::{out_of_reach_of, run_ms};
use crate::what_failed::failures_shown;
use crate::workspace::Workspace;
use crate::{Cx, Error, ROOM_LOG_EVERY, Stop};

pub const BUILD_STEP: &str = "build";
pub const PLACE_STEP: &str = "place";
pub const BUILDER_LOST: &str =
    "its job ended without the entry published, and its step will not come back to publish it";
pub const TREE_REMADE: &str = "its tree was made again for another run before what it kept was stored, so what is there now is not what it wrote";
pub const CAME_BACK_UNDER_ANOTHER_KEY: &str =
    "its step came back under another key and builds that one instead";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
pub struct Keeps {
    globs: Globs,
}

impl TryFrom<Vec<String>> for Keeps {
    type Error = Error;

    fn try_from(patterns: Vec<String>) -> Result<Keeps, Error> {
        Keeps::new(patterns)
    }
}

impl From<Keeps> for Vec<String> {
    fn from(keeps: Keeps) -> Vec<String> {
        keeps.globs.patterns().to_vec()
    }
}

impl Keeps {
    pub fn new(patterns: impl IntoIterator<Item = impl Into<String>>) -> Result<Keeps, Error> {
        let globs = Globs::new(patterns, |pattern, why| Error::BadKeepsPattern {
            pattern,
            why,
        })?;
        if globs.patterns().is_empty() {
            return Err(Error::KeepsNothing);
        }
        Ok(Keeps { globs })
    }

    pub fn patterns(&self) -> &[String] {
        self.globs.patterns()
    }

    pub fn keeps(&self, path: &str) -> bool {
        self.globs.matches(path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Build {
    pub name: String,
    pub command: Vec<String>,
    pub time_limit: SignedDuration,
    pub memory_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_needed: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<String>,
    pub keyed: Keyed,
    pub keeps: Keeps,
}

impl From<&Build> for Run {
    fn from(build: &Build) -> Run {
        Run {
            name: build.name.clone(),
            command: build.command.clone(),
            time_limit: build.time_limit,
            memory_max: build.memory_max,
            memory_needed: build.memory_needed,
            slots: build.slots.clone(),
        }
    }
}

impl Build {
    pub(crate) fn key_of(&self) -> KeyOf<'_> {
        KeyOf::Build {
            keeps: self.keeps.patterns(),
        }
    }
}

const SHOWN_VALUE_CHARS: usize = 200;

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn stated(name: &str, value: &[String]) -> Result<Input, Error> {
    let shown: String = value.join(" ").chars().take(SHOWN_VALUE_CHARS).collect();
    Ok(Input {
        kind: InputKind::Value,
        name: name.to_owned(),
        digest: sha256_hex(&serde_json::to_vec(value)?),
        shown: Some(shown),
    })
}

pub(crate) fn recorded_of(
    build: &Build,
    reads_tree: &str,
    env_sha256: &str,
    uses: &[UsedKey],
) -> Result<Recorded, Error> {
    let mut inputs = vec![
        stated("command", &build.command)?,
        Input {
            kind: InputKind::Content,
            name: String::from("reads"),
            digest: reads_tree.to_owned(),
            shown: Some(build.keyed.patterns().join(" ")),
        },
        Input {
            kind: InputKind::Value,
            name: String::from("environment"),
            digest: env_sha256.to_owned(),
            shown: None,
        },
    ];
    inputs.extend(build.keyed.seen().iter().map(|path| Input {
        kind: InputKind::Path,
        name: path.clone(),
        digest: sha256_hex(path.as_bytes()),
        shown: None,
    }));
    inputs.push(stated("keeps", build.keeps.patterns())?);
    inputs.extend(uses.iter().map(|used| Input {
        kind: InputKind::Entry,
        name: used.name.clone(),
        digest: used.key.clone(),
        shown: None,
    }));
    Ok(Recorded {
        name: build.name.clone(),
        fenced: true,
        inputs,
    })
}

pub(crate) fn in_build_order<'a>(
    root: Option<&'a Build>,
    uses: &'a [Build],
) -> Result<Vec<&'a Build>, Error> {
    fn visit<'a>(
        build: &'a Build,
        path: &mut Vec<&'a str>,
        order: &mut Vec<&'a Build>,
    ) -> Result<(), Error> {
        if path.contains(&build.name.as_str()) {
            let mut cycle: Vec<&str> = path.clone();
            cycle.push(&build.name);
            return Err(Error::BuildUsesItself {
                cycle: cycle.join(" uses "),
            });
        }
        if let Some(seen) = order.iter().find(|seen| seen.name == build.name) {
            if *seen == build {
                return Ok(());
            }
            return Err(Error::TwoBuildsOfOneName {
                name: build.name.clone(),
            });
        }
        path.push(&build.name);
        for used in build.keyed.used() {
            visit(used, path, order)?;
        }
        path.pop();
        order.push(build);
        Ok(())
    }
    let mut order = Vec::new();
    let mut path = Vec::new();
    if let Some(root) = root {
        visit(root, &mut path, &mut order)?;
    } else {
        for build in uses {
            visit(build, &mut path, &mut order)?;
        }
    }
    Ok(order)
}

#[derive(Serialize)]
struct BuildInput<'a> {
    name: &'a str,
    command: &'a [String],
    time_limit: SignedDuration,
    memory_max: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_needed: Option<u64>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    slots: &'a [String],
    reads: &'a [String],
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    sees: &'a [String],
    keeps: &'a [String],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    uses: Vec<String>,
    commit: &'a str,
}

fn build_input<'a>(build: &'a Build, commit: &'a str) -> BuildInput<'a> {
    BuildInput {
        name: &build.name,
        command: &build.command,
        time_limit: build.time_limit,
        memory_max: build.memory_max,
        memory_needed: build.memory_needed,
        slots: &build.slots,
        reads: build.keyed.patterns(),
        sees: build.keyed.seen(),
        keeps: build.keeps.patterns(),
        uses: build.keyed.used_names(),
        commit,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BuildRecord {
    build: String,
    key: String,
    hit: bool,
    #[serde(flatten)]
    judged: Judged,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    job: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    built_by: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output_tail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    what_failed: Option<Box<str>>,
}

impl BuildRecord {
    pub(crate) fn job(&self) -> Option<i64> {
        self.job
    }

    fn of(build: &Build, key: &str, judged: Judged) -> BuildRecord {
        BuildRecord {
            build: build.name.clone(),
            key: key.to_owned(),
            hit: false,
            judged,
            job: None,
            built_by: None,
            output_tail: None,
            what_failed: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltEntry {
    pub build: String,
    pub key: String,
    pub hit: bool,
    pub job: Option<i64>,
    pub built_by: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Built {
    There(BuiltEntry),
    Failed(Findings),
    NoVerdict { build: String, why: String },
}

impl From<BuildRecord> for Built {
    fn from(record: BuildRecord) -> Built {
        match record.judged {
            Judged::Pass => Built::There(BuiltEntry {
                build: record.build,
                key: record.key,
                hit: record.hit,
                job: record.job,
                built_by: record.built_by,
            }),
            Judged::Fail { exit, why } => Built::Failed(Findings {
                check: record.build,
                exit,
                why,
                what_failed: record.what_failed,
                output_tail: record.output_tail.unwrap_or_default(),
            }),
            Judged::NoVerdict { why } => Built::NoVerdict {
                build: record.build,
                why,
            },
        }
    }
}

#[derive(Serialize)]
struct PlaceInput<'a> {
    build: &'a str,
    key: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "placed", rename_all = "snake_case")]
pub enum Placed {
    Files { files: Vec<String> },
    Refused { why: String },
}

#[derive(Default)]
pub(crate) struct Waiting {
    since: Option<Timestamp>,
    logged: Option<Timestamp>,
    row: Option<tracker::LaneWaitId>,
}

pub(crate) enum BuilderIs {
    Writing { pid: u32 },
    Working(Option<Job>),
    Ended { step: i64, job: Job },
    Lost,
}

pub(crate) fn launched_for_the_latest_claim(
    store: &Store,
    key: &str,
    newest: Option<Job>,
) -> Result<Option<Job>, Error> {
    let claimed_at = last_claimed_at(store.sql()?, key)?;
    Ok(newest.filter(|job| claimed_at.is_none_or(|claimed| job.launched_at >= claimed)))
}

pub(crate) fn builder_of(
    store: &mut Store,
    os: &dyn Os,
    state_dir: &std::path::Path,
    key: &str,
    builder: &Builder,
    now: Timestamp,
) -> Result<BuilderIs, Error> {
    let builder = match builder {
        Builder::Step(effect) => *effect,
        Builder::Process(writer) => {
            return Ok(if cache::writer_is_gone(&Entries::of(state_dir), key)? {
                BuilderIs::Lost
            } else {
                BuilderIs::Writing { pid: writer.pid }
            });
        }
    };
    let found: Option<(i64, u32, u32, String, bool)> = store
        .sql()?
        .query_row(
            "SELECT unit, attempt, seq, kind, result IS NULL FROM effect WHERE id = ?1",
            params![builder],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let Some((unit, attempt, seq, kind, open)) = found else {
        return Ok(BuilderIs::Lost);
    };
    let unit = UnitId(unit);
    let session = Submitter::of_kind(&kind).is_some();
    let listed = if session {
        let newest = Jobs::new(store, os)
            .tagged_from(&SessionBuildTag::of_key(unit, attempt, builder, key))?
            .pop();
        launched_for_the_latest_claim(store, key, newest)?
    } else {
        Jobs::new(store, os).by_tag(&format!("t{unit}.a{attempt}.s{seq}"))?
    };
    let mut jobs = Jobs::new(store, os);
    let job = listed
        .map(|listed| jobs.observe(listed.id, now))
        .transpose()?;
    match job {
        Some(job) if !job.state.is_final() => return Ok(BuilderIs::Working(Some(job))),
        Some(job) if session => {
            return Ok(BuilderIs::Ended { step: builder, job });
        }
        _ => {}
    }
    let units = Tracker::new(store).list(None)?;
    if !open || !crate::work::step_may_come_back(&units, unit, attempt) {
        return Ok(BuilderIs::Lost);
    }
    if crate::work::live(&units, unit, attempt) || !landers_turn_left(store, state_dir, unit)? {
        return Ok(BuilderIs::Working(job));
    }
    Ok(match job {
        Some(job) => BuilderIs::Ended { step: builder, job },
        None => BuilderIs::Lost,
    })
}

pub fn step_writing(
    store: &mut Store,
    os: &dyn Os,
    state_dir: &std::path::Path,
    key: &str,
    step: i64,
    now: Timestamp,
) -> Result<Option<WrittenBy>, Error> {
    Ok(
        match builder_of(store, os, state_dir, key, &Builder::Step(step), now)? {
            BuilderIs::Working(job) => Some(WrittenBy::of_step(job.as_ref())),
            BuilderIs::Ended { .. } | BuilderIs::Writing { .. } | BuilderIs::Lost => None,
        },
    )
}

fn landers_turn_left(
    store: &Store,
    state_dir: &std::path::Path,
    unit: UnitId,
) -> Result<bool, Error> {
    let turns: Vec<(String, Option<String>)> = store
        .sql()?
        .prepare("SELECT branch, lander FROM branch_turn WHERE unit = ?1")?
        .query_map(params![unit.0], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(turns.iter().all(|(branch, lander)| {
        crate::lander_of::lander_seems_gone(state_dir, branch, lander.as_deref())
    }))
}

pub(crate) struct Finishing<'a> {
    pub(crate) key: &'a str,
    pub(crate) builder: i64,
    pub(crate) job: &'a Job,
    pub(crate) build: &'a Build,
}

pub(crate) fn judged_job(
    store: &Store,
    job: &Job,
    time_limit: SignedDuration,
) -> Result<Judged, Error> {
    let (ending, stopped_past_limit) = crate::tools::ended_job(job, store)?;
    fenced_verdict(
        &job.spec,
        &ending.ended,
        verdict_of(&ending, stopped_past_limit, time_limit),
    )
}

pub(crate) fn finish_entry(
    store: &mut Store,
    state_dir: &std::path::Path,
    finishing: &Finishing<'_>,
    now: Timestamp,
) -> Result<Judged, Error> {
    let Finishing {
        key,
        builder,
        job,
        build,
    } = *finishing;
    let ran = judged_job(store, job, build.time_limit)?;
    let entries = Entries::of(state_dir);
    let tree = hold_tree(&job.spec.dir, TreeLock::Shared)?;
    let alone = entries.lock(key, Lock::Exclusive)?;
    if !building_by(store.sql()?, key, builder)? {
        return Ok(ran);
    }
    let judged = match &ran {
        Judged::Pass => assembled(&entries, key, job, &build.keeps.globs)?,
        judged => judged.clone(),
    };
    let mut change = store.change()?;
    if !building_by(change.sql(), key, builder)? {
        drop(change);
        entries.unassembled(key)?;
        return Ok(ran);
    }
    match &judged {
        Judged::Pass => {
            entries.replace_in_place(key)?;
            change_entry(
                &mut change,
                key,
                EntryChange::Publish {
                    by: Builder::Step(builder),
                },
                &build.name,
                now,
            )?;
        }
        Judged::Fail { why, .. } | Judged::NoVerdict { why } => {
            change_entry(
                &mut change,
                key,
                EntryChange::Fail {
                    by: Builder::Step(builder),
                },
                why,
                now,
            )?;
        }
    }
    change.commit()?;
    drop(alone);
    drop(tree);
    tracing::info!(
        name: "build.finished_for",
        build = build.name,
        key,
        builder,
        job = job.id.0,
        verdict = judged.name(),
        "build.finished_for"
    );
    Ok(judged)
}

fn building_by(conn: &rusqlite::Connection, key: &str, builder: i64) -> Result<bool, Error> {
    Ok(entry_of(conn, key)?.is_some_and(|row| {
        row.state == State::Building && row.builder == Some(Builder::Step(builder))
    }))
}

fn assembled(
    entries: &Entries,
    key: &str,
    job: &Job,
    keeps: &crate::check::Globs,
) -> Result<Judged, Error> {
    let made = made_for(&job.spec.dir)?;
    if job.tag.is_none() || made != job.tag {
        tracing::warn!(
            name: "build.tree_remade",
            key,
            job = job.id.0,
            tag = job.tag,
            made_for = made,
            "build.tree_remade"
        );
        return Ok(Judged::NoVerdict {
            why: String::from(TREE_REMADE),
        });
    }
    Ok(match entries.assemble(key, &job.spec.dir, keeps)? {
        Ok(()) => Judged::Pass,
        Err(why) => kept_nothing_because(why),
    })
}

impl Cx<'_> {
    pub fn build(&mut self, candidate: &Candidate, build: &Build) -> Result<Built, Stop> {
        in_build_order(Some(build), build.keyed.used())?;
        Ok(Built::from(self.build_with_uses(candidate, build)?))
    }

    pub(crate) fn build_with_uses(
        &mut self,
        candidate: &Candidate,
        build: &Build,
    ) -> Result<BuildRecord, Stop> {
        let input = build_input(build, candidate.commit());
        if !build.keyed.used().is_empty() {
            let published = match self.next_step_is(BUILD_STEP, &input)? {
                Some(recorded) => recorded,
                None => {
                    self.unless_previewing_work(BUILD_STEP)?;
                    let key = self.build_key_at(build, candidate.commit())?;
                    state_of(self.store.sql()?, &key)? == State::Published
                }
            };
            if !published {
                for used in build.keyed.used() {
                    let record = self.build_with_uses(candidate, used)?;
                    if record.judged != Judged::Pass {
                        return Ok(record);
                    }
                }
            }
        }
        self.step(BUILD_STEP, &input, |cx, in_flight| {
            cx.run_build(candidate, build, in_flight)
        })
    }

    pub fn place(&mut self, workspace: &Workspace, built: &BuiltEntry) -> Result<Placed, Stop> {
        let input = PlaceInput {
            build: &built.build,
            key: &built.key,
        };
        self.step(PLACE_STEP, &input, |cx, in_flight| {
            let tracked = cx
                .git()
                .bytes(&workspace.path, &["ls-files", "-z"], None)
                .map_err(Error::from)?;
            let tracked: Vec<String> = tracked
                .split(|byte| *byte == 0)
                .filter(|path| !path.is_empty())
                .map(|path| String::from_utf8_lossy(path).into_owned())
                .collect();
            let mut held = Paths::new();
            for path in &tracked {
                held.hold(path, Holds::Tracked).ok();
            }
            let placed = take_entries_resuming(
                cx.store,
                cx.state_dir,
                &[(built.build.as_str(), built.key.as_str())],
                held,
                &workspace.path,
                cx.clock.now(),
                in_flight.resuming,
            )?;
            let placed = match placed {
                Ok(files) => Placed::Files {
                    files: files.into_iter().map(|file| file.path).collect(),
                },
                Err(why) => Placed::Refused { why },
            };
            tracing::info!(
                name: "build.placed",
                unit = cx.unit.id.0,
                attempt = cx.attempt,
                build = built.build,
                key = built.key,
                placed = matches!(placed, Placed::Files { .. }),
                "build.placed"
            );
            Ok(placed)
        })
    }

    pub fn build_key_at(&self, build: &Build, commit: &str) -> Result<String, Stop> {
        self.refuse_in_a_preview(BUILD_STEP)?;
        Ok(self
            .key_at(build.key_of(), &build.command, &build.keyed, commit)?
            .key)
    }

    fn run_build(
        &mut self,
        candidate: &Candidate,
        build: &Build,
        in_flight: InFlight,
    ) -> Result<BuildRecord, Stop> {
        let effect = in_flight.effect;
        if let Some(job) = self.found_by_tag(in_flight.seq)? {
            return match self.key_ran_at(
                build.key_of(),
                &build.command,
                &build.keyed,
                candidate.commit(),
                &job,
            )? {
                Some(keying) => {
                    let key = keying.key.clone();
                    self.finish_build(build, &keying, &key, &job, effect)
                }
                None => self.ran_under_no_known_key(build, &job, effect),
            };
        }
        let keying = self.key_at(
            build.key_of(),
            &build.command,
            &build.keyed,
            candidate.commit(),
        )?;
        let key = keying.key.clone();
        self.let_go_of_other_keys(&key, effect)?;
        let fenced = self.fence_for(&keying, &build.keyed)?;
        let mut waiting = Waiting::default();
        loop {
            let row = entry_of(self.store.sql()?, &key)?;
            match row.map(|row| (row.state, row.builder)) {
                Some((State::Published, _)) => {
                    if let Some(built_by) = used(self.store.sql()?, &key, self.clock.now())? {
                        tracing::info!(
                            name: "build.hit",
                            unit = self.unit.id.0,
                            attempt = self.attempt,
                            build = build.name,
                            commit = candidate.commit(),
                            key,
                            built_by = %built_by,
                            "build.hit"
                        );
                        self.end_build_wait(&mut waiting);
                        return Ok(BuildRecord {
                            hit: true,
                            built_by: built_by.step(),
                            ..BuildRecord::of(build, &key, Judged::Pass)
                        });
                    }
                }
                Some((State::Building, Some(Builder::Step(builder)))) if builder == effect => break,
                Some((State::Building, Some(builder))) => {
                    self.wait_for_builder(build, &key, builder, &mut waiting)?;
                }
                _ => {
                    if let Err(why) = &fenced {
                        self.end_build_wait(&mut waiting);
                        return Ok(self.no_fence(build, &key, why));
                    }
                    if self.claim_key(
                        &key,
                        effect,
                        &recorded_of(build, keying.reads_tree(), &keying.env_sha256, &keying.uses)?,
                    )? {
                        break;
                    }
                }
            }
        }
        self.end_build_wait(&mut waiting);
        let fenced = match fenced {
            Ok(fenced) => fenced,
            Err(why) => {
                self.fail_key(&key, effect, &why)?;
                return Ok(self.no_fence(build, &key, &why));
            }
        };
        let entries = Entries::of(self.state_dir);
        let alone = entries.lock(&key, Lock::Exclusive)?;
        entries.clear(&key)?;
        drop(alone);
        let (job, dir) =
            match self.launch_keyed(&keying, fenced, &Run::from(build), in_flight.seq)? {
                Ok(launched) => launched,
                Err(why) => {
                    self.fail_key(&key, effect, &why)?;
                    let record = BuildRecord::of(build, &key, Judged::NoVerdict { why });
                    self.log_build(&record, 0);
                    return Ok(record);
                }
            };
        tracing::info!(
            name: "build.started",
            unit = self.unit.id.0,
            attempt = self.attempt,
            build = build.name,
            commit = candidate.commit(),
            key,
            job = job.id.0,
            tree = %dir.display(),
            "build.started"
        );
        self.finish_build(build, &keying, &key, &job, effect)
    }

    fn ran_under_no_known_key(
        &mut self,
        build: &Build,
        job: &Job,
        effect: i64,
    ) -> Result<BuildRecord, Stop> {
        self.wait(job.id, build.time_limit, None)?;
        let why = crate::keyed::env_not_recorded(job.id);
        let held: Vec<String> = self
            .store
            .sql()?
            .prepare("SELECT key FROM cache_entry WHERE builder = ?1 AND state = 'building'")
            .map_err(Error::from)?
            .query_map(params![effect], |row| row.get(0))
            .map_err(Error::from)?
            .collect::<Result<_, _>>()
            .map_err(Error::from)?;
        for key in &held {
            self.fail_key(key, effect, &why)?;
        }
        let record = BuildRecord {
            job: Some(job.id.0),
            ..BuildRecord::of(
                build,
                held.first().map_or("", String::as_str),
                Judged::NoVerdict { why },
            )
        };
        self.log_build(&record, 0);
        Ok(record)
    }

    fn no_fence(&self, build: &Build, key: &str, why: &str) -> BuildRecord {
        let record = BuildRecord::of(
            build,
            key,
            Judged::NoVerdict {
                why: format!("{}: {why}", crate::check::CANNOT_FENCE),
            },
        );
        self.log_build(&record, 0);
        record
    }

    fn finish_build(
        &mut self,
        build: &Build,
        keying: &Keying,
        key: &str,
        job: &Job,
        effect: i64,
    ) -> Result<BuildRecord, Stop> {
        let waited = self.wait(job.id, build.time_limit, None)?;
        let ending = crate::check::ending_of(&waited.job);
        let judged = fenced_verdict(
            &waited.job.spec,
            &ending.ended,
            verdict_of(&ending, waited.timed_out(), build.time_limit),
        )?;
        let row = entry_of(self.store.sql()?, key)?;
        let ours = row
            .as_ref()
            .filter(|row| row.builder == Some(Builder::Step(effect)))
            .map(|row| row.state);
        let judged = match (judged, ours) {
            (Judged::Pass, Some(State::Published)) => Judged::Pass,
            (Judged::Pass, Some(State::Building)) => {
                self.publish(build, key, &waited.job, effect)?
            }
            (Judged::Pass, _) => {
                match crate::entries::kept_in(&waited.job.spec.dir, &build.keeps.globs)? {
                    Ok(found) if !found.is_empty() => {
                        tracing::warn!(
                            name: "build.taken_over",
                            unit = self.unit.id.0,
                            attempt = self.attempt,
                            build = build.name,
                            key,
                            "build.taken_over"
                        );
                        return Err(Stop::ClaimLost);
                    }
                    Ok(_) => nothing_kept(build),
                    Err(why) => kept_nothing_because(why),
                }
            }
            (judged, Some(State::Building)) => {
                self.fail_key(key, effect, &ending.ended.to_string())?;
                judged
            }
            (judged, _) => judged,
        };
        if let Err(error) = keying.place.remove_tree() {
            tracing::warn!(
                name: "build.tree_kept",
                unit = self.unit.id.0,
                attempt = self.attempt,
                build = build.name,
                why = %error,
                "build.tree_kept"
            );
        }
        let output_tail = match judged {
            Judged::Fail { .. } => Some(output_tail(&waited.job.spec.output)?),
            _ => None,
        };
        let what_failed = failures_shown(&judged, &waited.job.spec.output, &[])?;
        let record = BuildRecord {
            job: Some(waited.job.id.0),
            built_by: matches!(judged, Judged::Pass).then_some(effect),
            output_tail,
            what_failed,
            ..BuildRecord::of(build, key, judged)
        };
        self.log_build(&record, run_ms(&waited.job));
        Ok(record)
    }

    fn publish(
        &mut self,
        build: &Build,
        key: &str,
        job: &Job,
        effect: i64,
    ) -> Result<Judged, Stop> {
        let now = self.clock.now();
        self.keep_lease(now)?;
        let entries = Entries::of(self.state_dir);
        let tree = hold_tree(&job.spec.dir, TreeLock::Shared)?;
        let alone = entries.lock(key, Lock::Exclusive)?;
        if !entries.entry(key).exists() {
            match assembled(&entries, key, job, &build.keeps.globs)? {
                Judged::Pass => {}
                Judged::Fail { why, exit } => {
                    drop(alone);
                    drop(tree);
                    self.fail_key(key, effect, &why)?;
                    return Ok(Judged::Fail { exit, why });
                }
                Judged::NoVerdict { why } => {
                    drop(alone);
                    drop(tree);
                    self.fail_key(key, effect, &why)?;
                    return Ok(Judged::NoVerdict { why });
                }
            }
        }
        let mut change = self.store.change()?;
        let still_ours = entry_of(change.sql(), key)?.is_some_and(|row| {
            row.state == State::Building && row.builder == Some(Builder::Step(effect))
        });
        if !still_ours {
            drop(change);
            tracing::warn!(
                name: "build.taken_over",
                unit = self.unit.id.0,
                attempt = self.attempt,
                build = build.name,
                key,
                "build.taken_over"
            );
            return Err(Stop::ClaimLost);
        }
        entries.put_in_place(key)?;
        let now = self.clock.now();
        change_entry(
            &mut change,
            key,
            EntryChange::Publish {
                by: Builder::Step(effect),
            },
            &build.name,
            now,
        )?;
        change.commit()?;
        drop(alone);
        drop(tree);
        Ok(Judged::Pass)
    }

    fn claim_key(&mut self, key: &str, effect: i64, recorded: &Recorded) -> Result<bool, Stop> {
        let now = self.clock.now();
        let (fence, unit, attempt) = (self.fence, self.unit.id, self.attempt);
        let mut change = self.store.change()?;
        crate::fenced(fence, change.sql(), unit, attempt)?;
        cache::record_inputs(&change, key, recorded)?;
        let claimed = change_entry(
            &mut change,
            key,
            EntryChange::Claim {
                by: Builder::Step(effect),
            },
            "",
            now,
        )?;
        change.commit()?;
        Ok(claimed.is_some())
    }

    fn fail_key(&mut self, key: &str, effect: i64, why: &str) -> Result<(), Stop> {
        let now = self.clock.now();
        let mut change = self.store.change()?;
        change_entry(
            &mut change,
            key,
            EntryChange::Fail {
                by: Builder::Step(effect),
            },
            why,
            now,
        )?;
        change.commit()?;
        Ok(())
    }

    fn let_go_of_other_keys(&mut self, key: &str, effect: i64) -> Result<(), Stop> {
        let held: Vec<String> = self
            .store
            .sql()?
            .prepare(
                "SELECT key FROM cache_entry WHERE builder = ?1 AND state = 'building' AND key != ?2",
            )
            .map_err(Error::from)?
            .query_map(params![effect, key], |row| row.get(0))
            .map_err(Error::from)?
            .collect::<Result<_, _>>()
            .map_err(Error::from)?;
        for other in held {
            let now = self.clock.now();
            let mut change = self.store.change()?;
            change_entry(
                &mut change,
                &other,
                EntryChange::BuilderLost {
                    of: Builder::Step(effect),
                },
                CAME_BACK_UNDER_ANOTHER_KEY,
                now,
            )?;
            change.commit()?;
        }
        Ok(())
    }

    fn wait_for_builder(
        &mut self,
        build: &Build,
        key: &str,
        builder: Builder,
        waiting: &mut Waiting,
    ) -> Result<(), Stop> {
        let now = self.clock.now();
        let (job, by) = match builder_of(self.store, self.os, self.state_dir, key, &builder, now)? {
            BuilderIs::Writing { pid } => (None, WrittenBy::Process(pid)),
            BuilderIs::Working(job) => {
                if job.as_ref().is_none_or(|job| job.state.is_final()) {
                    crate::work::expire_claims_of_gone_holders(
                        self.store,
                        self.state_dir,
                        self.settings.max_attempts,
                        now,
                    )?;
                }
                let by = WrittenBy::of_step(job.as_ref());
                (job, by)
            }
            BuilderIs::Ended { step, job } => {
                finish_entry(
                    self.store,
                    self.state_dir,
                    &Finishing {
                        key,
                        builder: step,
                        job: &job,
                        build,
                    },
                    now,
                )?;
                return Ok(());
            }
            BuilderIs::Lost => {
                let mut change = self.store.change()?;
                change_entry(
                    &mut change,
                    key,
                    EntryChange::BuilderLost {
                        of: builder.clone(),
                    },
                    BUILDER_LOST,
                    now,
                )?;
                change.commit()?;
                return Ok(());
            }
        };
        let since = *waiting.since.get_or_insert(now);
        if waiting
            .logged
            .is_none_or(|logged| now.duration_since(logged) >= ROOM_LOG_EVERY)
        {
            tracing::info!(
                name: "build.waits_for_builder",
                unit = self.unit.id.0,
                attempt = self.attempt,
                build = build.name,
                key,
                builder = %builder,
                builder_job = job.as_ref().map(|job| job.id.0),
                waited_ms = now.duration_since(since).as_millis(),
                "build.waits_for_builder"
            );
            waiting.logged = Some(now);
        }
        let jobs = Jobs::new(self.store, self.os);
        let out_of_reach = job.as_ref().and_then(|job| out_of_reach_of(&jobs, job));
        self.tell_its_session_of(out_of_reach);
        self.record_build_wait(waiting, || waits_for_builder(&build.name, key, by));
        self.unless_the_owner_stops_it()?;
        self.keep_lease(now)?;
        self.clock.sleep(self.settings.poll);
        Ok(())
    }

    pub(crate) fn record_build_wait(
        &mut self,
        waiting: &mut Waiting,
        why: impl FnOnce() -> String,
    ) {
        if waiting.row.is_none() && !crate::held_by_a_session(&self.settings.holder) {
            let wait = tracker::BuildWait {
                unit: self.unit.id,
                attempt: self.attempt,
                why: why(),
            };
            let clock = self.clock;
            match tracker::LaneWaits::new(self.store).waits_for_build(
                &self.settings.holder,
                &wait,
                || clock.now(),
            ) {
                Ok(id) => waiting.row = Some(id),
                Err(error) => {
                    tracing::warn!(name: "lane.build_wait_not_recorded", holder = self.settings.holder, why = %error, "lane.build_wait_not_recorded");
                }
            }
        }
    }

    pub(crate) fn end_build_wait(&mut self, waiting: &mut Waiting) {
        if waiting.row.take().is_none() {
            return;
        }
        let clock = self.clock;
        if let Err(error) = tracker::LaneWaits::new(self.store).end(
            &self.settings.holder,
            tracker::WaitsOn::Build,
            || clock.now(),
        ) {
            tracing::warn!(name: "lane.build_wait_not_ended", holder = self.settings.holder, why = %error, "lane.build_wait_not_ended");
        }
    }

    fn log_build(&self, record: &BuildRecord, run_ms: i64) {
        let verdict = match record.judged {
            Judged::Pass => "pass",
            Judged::Fail { .. } => "fail",
            Judged::NoVerdict { .. } => "no_verdict",
        };
        tracing::info!(
            name: "build.ended",
            unit = self.unit.id.0,
            attempt = self.attempt,
            build = record.build,
            key = record.key,
            verdict,
            job = record.job,
            run_ms,
            "build.ended"
        );
    }
}

pub fn waits_for_builder(build: &str, key: &str, by: WrittenBy) -> String {
    format!(
        "the build {build} under key {} is being built by {by}",
        &key[..12]
    )
}

fn nothing_kept(build: &Build) -> Judged {
    kept_nothing_because(crate::entries::nothing_matched(&build.keeps.globs))
}

fn kept_nothing_because(why: String) -> Judged {
    Judged::Fail {
        exit: Some(0),
        why: format!("its command exited 0, but {why}"),
    }
}
