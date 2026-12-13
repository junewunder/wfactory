use jiff::{SignedDuration, Timestamp};
use jobs::{Ended, Job, Jobs};
use machines::Machine;
use machines::entry::State;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tracker::{Tracker, UnitId};

use crate::check::{Findings, Globs, Judged, fenced_verdict, output_tail, verdict_of};
use crate::command::Run;
use crate::entries::{
    Entries, EntryChange, Holds, Lock, Paths, change_entry, entry_of, state_of,
    take_entries_resuming, used,
};
use crate::journal::InFlight;
use crate::keyed::{KeyOf, Keyed, Keying};
use crate::session::Candidate;
use crate::wait::run_ms;
use crate::workspace::Workspace;
use crate::{Cx, Error, ROOM_LOG_EVERY, Stop};

pub const BUILD_STEP: &str = "build";
pub const PLACE_STEP: &str = "place";
pub const BUILDER_LOST: &str =
    "its job ended without the entry published, and its step will not come back to publish it";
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
}

impl BuildRecord {
    fn of(build: &Build, key: &str, judged: Judged) -> BuildRecord {
        BuildRecord {
            build: build.name.clone(),
            key: key.to_owned(),
            hit: false,
            judged,
            job: None,
            built_by: None,
            output_tail: None,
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
struct Waiting {
    since: Option<Timestamp>,
    logged: Option<Timestamp>,
}

struct Builder {
    unit: UnitId,
    attempt: u32,
    seq: u32,
    open: bool,
}

impl Cx<'_> {
    pub fn build(&mut self, candidate: &Candidate, build: &Build) -> Result<Built, Stop> {
        in_build_order(Some(build), build.keyed.used())?;
        self.build_with_uses(candidate, build)
    }

    pub(crate) fn build_with_uses(
        &mut self,
        candidate: &Candidate,
        build: &Build,
    ) -> Result<Built, Stop> {
        let input = build_input(build, candidate.commit());
        if !build.keyed.used().is_empty() {
            let published = match self.next_step_is(BUILD_STEP, &input)? {
                Some(recorded) => recorded,
                None => {
                    let key = self.build_key_at(build, candidate.commit())?;
                    state_of(self.store.sql()?, &key)? == State::Published
                }
            };
            if !published {
                for used in build.keyed.used() {
                    match self.build_with_uses(candidate, used)? {
                        Built::There(_) => {}
                        not_there => return Ok(not_there),
                    }
                }
            }
        }
        let record: BuildRecord = self.step(BUILD_STEP, &input, |cx, in_flight| {
            cx.run_build(candidate, build, in_flight)
        })?;
        Ok(Built::from(record))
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
        let keying = self.key_at(
            build.key_of(),
            &build.command,
            &build.keyed,
            candidate.commit(),
        )?;
        let effect = in_flight.effect;
        if let Some(job) = self.found_by_tag(in_flight.seq)? {
            let key = keying.of_job(build.key_of(), &build.command, &build.keyed, &job)?;
            return self.finish_build(build, &keying, &key, &job, effect);
        }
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
                            built_by,
                            "build.hit"
                        );
                        return Ok(BuildRecord {
                            hit: true,
                            built_by: Some(built_by),
                            ..BuildRecord::of(build, &key, Judged::Pass)
                        });
                    }
                }
                Some((State::Building, Some(builder))) if builder == effect => break,
                Some((State::Building, Some(builder))) => {
                    self.wait_for_builder(build, &key, builder, &mut waiting)?;
                }
                _ => {
                    if let Err(why) = &fenced {
                        return Ok(self.no_fence(build, &key, why));
                    }
                    if self.claim_key(&key, effect)? {
                        break;
                    }
                }
            }
        }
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
        let ended = waited.job.ending.as_ref().map_or_else(
            || Ended::Lost {
                why: String::from("no ending recorded"),
            },
            |ending| ending.ended.clone(),
        );
        let judged = fenced_verdict(
            &ended,
            verdict_of(&ended, waited.timed_out, build.time_limit),
        );
        let tree = std::path::absolute(keying.place.tree()).map_err(|source| Error::Io {
            what: "resolve",
            path: keying.place.tree(),
            source,
        })?;
        let row = entry_of(self.store.sql()?, key)?;
        let ours = row
            .as_ref()
            .filter(|row| row.builder == Some(effect))
            .map(|row| row.state);
        let judged = match (judged, ours) {
            (Judged::Pass, Some(State::Published)) => Judged::Pass,
            (Judged::Pass, Some(State::Building)) => self.publish(build, key, &tree, effect)?,
            (Judged::Pass, _) => match crate::entries::kept_in(&tree, &build.keeps.globs)? {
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
            },
            (judged, Some(State::Building)) => {
                self.fail_key(key, effect, &ended.to_string())?;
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
        let record = BuildRecord {
            job: Some(waited.job.id.0),
            built_by: matches!(judged, Judged::Pass).then_some(effect),
            output_tail,
            ..BuildRecord::of(build, key, judged)
        };
        self.log_build(&record, run_ms(&waited.job));
        Ok(record)
    }

    fn publish(
        &mut self,
        build: &Build,
        key: &str,
        tree: &std::path::Path,
        effect: i64,
    ) -> Result<Judged, Stop> {
        let now = self.clock.now();
        self.keep_lease(now)?;
        let entries = Entries::of(self.state_dir);
        let alone = entries.lock(key, Lock::Exclusive)?;
        if !entries.entry(key).exists() {
            match entries.assemble(key, tree, &build.keeps.globs)? {
                Ok(()) => {}
                Err(why) => {
                    drop(alone);
                    self.fail_key(key, effect, &why)?;
                    return Ok(kept_nothing_because(why));
                }
            }
        }
        let mut change = self.store.change()?;
        let still_ours = entry_of(change.sql(), key)?
            .is_some_and(|row| row.state == State::Building && row.builder == Some(effect));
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
            EntryChange::Publish { by: effect },
            &build.name,
            now,
        )?;
        change.commit()?;
        drop(alone);
        Ok(Judged::Pass)
    }

    fn claim_key(&mut self, key: &str, effect: i64) -> Result<bool, Stop> {
        let now = self.clock.now();
        let (fence, unit, attempt) = (self.fence, self.unit.id, self.attempt);
        let mut change = self.store.change()?;
        crate::fenced(fence, change.sql(), unit, attempt)?;
        let claimed = change_entry(&mut change, key, EntryChange::Claim { by: effect }, "", now)?;
        change.commit()?;
        Ok(claimed.is_some())
    }

    fn fail_key(&mut self, key: &str, effect: i64, why: &str) -> Result<(), Stop> {
        let now = self.clock.now();
        let mut change = self.store.change()?;
        change_entry(&mut change, key, EntryChange::Fail { by: effect }, why, now)?;
        change.commit()?;
        Ok(())
    }

    fn let_go_of_other_keys(&mut self, key: &str, effect: i64) -> Result<(), Stop> {
        let held: Vec<String> = self
            .store
            .sql()?
            .prepare(
                "SELECT key FROM build_entry WHERE builder = ?1 AND state = 'building' AND key != ?2",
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
                EntryChange::BuilderLost { of: effect },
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
        builder: i64,
        waiting: &mut Waiting,
    ) -> Result<(), Stop> {
        let now = self.clock.now();
        let found: Option<(i64, u32, u32, bool)> = self
            .store
            .sql()?
            .query_row(
                "SELECT unit, attempt, seq, result IS NULL FROM effect WHERE id = ?1",
                params![builder],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(Error::from)?;
        let found = found.map(|(unit, attempt, seq, open)| Builder {
            unit: UnitId(unit),
            attempt,
            seq,
            open,
        });
        let mut job = None;
        if let Some(found) = &found {
            let tag = format!("t{}.a{}.s{}", found.unit, found.attempt, found.seq);
            let mut jobs = Jobs::new(self.store, self.os);
            if let Some(listed) = jobs.by_tag(&tag).map_err(Error::from)? {
                job = Some(jobs.observe(listed.id, now).map_err(Error::from)?);
            }
        }
        let running = job.as_ref().is_some_and(|job| !job.state.is_final());
        if !running {
            let units = Tracker::new(self.store).list(None).map_err(Error::from)?;
            let comes_back = found.as_ref().is_some_and(|found| {
                found.open && crate::work::step_may_come_back(&units, found.unit, found.attempt)
            });
            if !comes_back {
                let mut change = self.store.change()?;
                change_entry(
                    &mut change,
                    key,
                    EntryChange::BuilderLost { of: builder },
                    BUILDER_LOST,
                    now,
                )?;
                change.commit()?;
                return Ok(());
            }
        }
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
                builder,
                builder_job = job.as_ref().map(|job| job.id.0),
                waited_ms = now.duration_since(since).as_millis(),
                "build.waits_for_builder"
            );
            waiting.logged = Some(now);
        }
        if self.recalling() {
            return Err(Stop::Recalled);
        }
        self.keep_lease(now)?;
        self.clock.sleep(self.settings.poll);
        Ok(())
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

fn nothing_kept(build: &Build) -> Judged {
    kept_nothing_because(crate::entries::nothing_matched(&build.keeps.globs))
}

fn kept_nothing_because(why: String) -> Judged {
    Judged::Fail {
        exit: Some(0),
        why: format!("its command exited 0 but it kept nothing: {why}"),
    }
}
