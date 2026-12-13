use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::{Ended, Job, Jobs, Request};
use machines::Machine;
use machines::unit::State;
use os::Os;
use store::Store;
use tracker::{LaneWaits, Run, RunId, Runs, Tracker};

use crate::work::{CheckRunTag, SessionJobTag, StepTag};
use crate::{Clock, Error, Stopwatch};

pub const KEEPER_ACTOR: &str = "keeper";
pub const DIES_FAST_WITHIN: SignedDuration = SignedDuration::from_mins(10);
pub const FAST_DEATHS_TO_LEAVE_DOWN: usize = 2;
pub const LANDER_SEAT: u32 = 0;
pub const NO_LONGER_WANTED: &str = "the run no longer wants it";
pub const STOPPED_AT_STOP_TIME: &str = "the run reached its stop time and its grace period ran out, so the keeper stopped this attempt's work";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Member {
    Lane(u32),
    Lander,
}

impl Member {
    pub fn seat(self) -> u32 {
        match self {
            Member::Lane(lane) => lane,
            Member::Lander => LANDER_SEAT,
        }
    }

    fn of_seat(seat: u32) -> Member {
        if seat == LANDER_SEAT {
            Member::Lander
        } else {
            Member::Lane(seat)
        }
    }
}

impl std::fmt::Display for Member {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Member::Lane(lane) => f.write_str(&tracker::lane_holder(*lane)),
            Member::Lander => f.write_str("lander"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MemberTag {
    pub run: RunId,
    pub member: Member,
    pub start: u32,
}

impl MemberTag {
    pub fn parse(tag: &str) -> Option<MemberTag> {
        let rest = tag.strip_prefix("run")?;
        let (run, rest) = rest.split_once(".m")?;
        let (seat, start) = rest.split_once(".n")?;
        Some(MemberTag {
            run: RunId(run.parse().ok()?),
            member: Member::of_seat(seat.parse().ok()?),
            start: start.parse().ok()?,
        })
    }

    pub fn of_run(run: RunId) -> String {
        format!("run{run}.m")
    }
}

impl std::fmt::Display for MemberTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}.n{}",
            MemberTag::of_run(self.run),
            self.member.seat(),
            self.start
        )
    }
}

pub type Launch<'a> = &'a dyn Fn(Member, &Run) -> Request;
pub type FileBuild<'a> = &'a dyn Fn(&Path) -> Result<os::Build, os::BuildUnread>;

pub struct Keeper<'a> {
    store: &'a mut Store,
    os: &'a dyn Os,
    clock: &'a dyn Clock,
    launch: Launch<'a>,
    build: os::Build,
    file_build: FileBuild<'a>,
    grace: Option<(RunId, Timestamp, Stopwatch)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    NoRun,
    Keeping(RunId),
    Closed(RunId),
    AnotherBuildInstalled {
        run: RunId,
        file: PathBuf,
        installed: os::Build,
    },
}

#[derive(Debug, Clone, Default)]
struct Seen {
    jobs: Vec<Job>,
}

impl Seen {
    fn latest(&self) -> Option<&Job> {
        self.jobs.last()
    }

    fn alive(&self) -> bool {
        self.latest().is_some_and(|job| !job.state.is_final())
    }

    fn fast_deaths(&self, since: Timestamp) -> Vec<&Job> {
        self.jobs
            .iter()
            .rev()
            .take(FAST_DEATHS_TO_LEAVE_DOWN)
            .filter(|job| job.launched_at >= since && died_fast(job))
            .collect()
    }
}

fn died_fast(job: &Job) -> bool {
    let Some(ending) = &job.ending else {
        return false;
    };
    let died = match ending.ended {
        Ended::Stopped => false,
        Ended::Exited { code } => code != 0 && code != i32::from(os::LOOK_AGAIN_EXIT),
        Ended::Signaled { .. } | Ended::OutOfMemory | Ended::Lost { .. } => true,
    };
    let lived = job
        .ended_at
        .map(|ended| ended.duration_since(job.launched_at));
    died && lived.is_some_and(|lived| lived < DIES_FAST_WITHIN)
}

fn how_it_ended(job: &Job) -> String {
    job.ending.as_ref().map_or_else(
        || String::from("unknown"),
        |ending| ending.ended.to_string(),
    )
}

impl<'a> Keeper<'a> {
    pub fn new(
        store: &'a mut Store,
        os: &'a dyn Os,
        clock: &'a dyn Clock,
        launch: Launch<'a>,
        build: os::Build,
        file_build: FileBuild<'a>,
    ) -> Keeper<'a> {
        Keeper {
            store,
            os,
            clock,
            launch,
            build,
            file_build,
            grace: None,
        }
    }

    pub fn clock(&self) -> &dyn Clock {
        self.clock
    }

    fn past_grace(&mut self, run: &Run) -> bool {
        let Some(until) = run.until else {
            self.grace = None;
            return false;
        };
        if !run.past_until(self.clock.now()) {
            self.grace = None;
            return false;
        }
        let watch = match self.grace {
            Some((id, since, watch)) if id == run.id && since == until => watch,
            _ => {
                let watch = Stopwatch::since(self.clock, until);
                self.grace = Some((run.id, until, watch));
                watch
            }
        };
        watch.elapsed(self.clock) >= run.grace
    }
    pub fn keep(&mut self, on_down: &mut dyn FnMut() -> Result<(), String>) -> Result<Kept, Error> {
        let Some(run) = Runs::new(self.store).open_run()? else {
            return Ok(Kept::NoRun);
        };
        let span = tracing::info_span!("keeper", run = run.id.0);
        let _entered = span.enter();
        let now = self.clock.now();
        let run = if run.on_build(&self.build) {
            run
        } else {
            Runs::new(self.store).move_to_build(&run, &self.build, || now)?
        };
        let mut seen = self.members(&run, now)?;
        self.move_members(&run, &mut seen, now)?;
        for (member, found) in &seen {
            if !found.alive() {
                let clock = self.clock;
                LaneWaits::new(self.store).end_all(&member.to_string(), || clock.now())?;
            }
        }
        let held = self.held_by_lanes()?;
        let past_grace = self.past_grace(&run);
        if past_grace {
            self.stop_overrunning(&held, now)?;
        }
        let mut lanes: Vec<u32> = (1..=run.lanes).collect();
        lanes.extend(held.keys().copied());
        lanes.sort_unstable();
        lanes.dedup();
        for lane in lanes {
            let member = Member::Lane(lane);
            let wanted = !run.left_down.contains_key(&lane)
                && (held.contains_key(&lane) || (!run.past_until(now) && lane <= run.lanes));
            if let Some(ended) = self.bring_up(&run, member, wanted, &mut seen, now)? {
                return Ok(ended);
            }
        }
        let lanes_alive = seen
            .iter()
            .any(|(member, seen)| matches!(member, Member::Lane(_)) && seen.alive());
        let lander_wanted = !run.left_down.contains_key(&LANDER_SEAT)
            && !past_grace
            && (!run.past_until(now) || lanes_alive || !crate::nothing_to_land(self.store)?);
        let lander = seen.entry(Member::Lander).or_default().clone();
        if lander.alive() && !lander_wanted {
            if let Some(job) = lander.latest() {
                self.stop_member(&run, Member::Lander, job, NO_LONGER_WANTED, now)?;
            }
        } else if let Some(ended) =
            self.bring_up(&run, Member::Lander, lander_wanted, &mut seen, now)?
        {
            return Ok(ended);
        }
        let anything_alive = seen.values().any(Seen::alive);
        if run.past_until(now) && !anything_alive && !lander_wanted {
            if let Err(why) = on_down() {
                tracing::warn!(name: "keeper.on_down_failed", run = run.id.0, why, "keeper.on_down_failed");
            }
            if Runs::new(self.store).close(&run, || self.clock.now())? {
                return Ok(Kept::Closed(run.id));
            }
        }
        Ok(Kept::Keeping(run.id))
    }

    fn members(&mut self, run: &Run, now: Timestamp) -> Result<BTreeMap<Member, Seen>, Error> {
        let prefix = MemberTag::of_run(run.id);
        let mut jobs = Jobs::new(self.store, self.os);
        let ours: Vec<Job> = jobs
            .list(None)?
            .into_iter()
            .filter(|job| {
                job.tag
                    .as_deref()
                    .is_some_and(|tag| tag.starts_with(&prefix))
            })
            .collect();
        let mut seen: BTreeMap<Member, Seen> = BTreeMap::new();
        for job in ours {
            let Some(tag) = job.tag.as_deref().and_then(MemberTag::parse) else {
                continue;
            };
            let job = if job.state.is_final() {
                job
            } else {
                jobs.observe(job.id, now)?
            };
            seen.entry(tag.member).or_default().jobs.push(job);
        }
        Ok(seen)
    }

    fn held_by_lanes(&mut self) -> Result<BTreeMap<u32, Vec<(tracker::UnitId, u32)>>, Error> {
        let mut held: BTreeMap<u32, Vec<(tracker::UnitId, u32)>> = BTreeMap::new();
        for unit in Tracker::new(self.store).list(Some(State::Claimed))? {
            if let Some(lane) = unit.holder.as_deref().and_then(tracker::lane_of_holder) {
                held.entry(lane).or_default().push((unit.id, unit.attempt));
            }
        }
        Ok(held)
    }

    fn stop_overrunning(
        &mut self,
        held: &BTreeMap<u32, Vec<(tracker::UnitId, u32)>>,
        now: Timestamp,
    ) -> Result<(), Error> {
        for &(unit, attempt) in held.values().flatten() {
            Runs::new(self.store).do_not_count(unit, attempt, STOPPED_AT_STOP_TIME, now)?;
            let mut jobs = Jobs::new(self.store, self.os);
            for job in jobs.list(None)? {
                if job.state.is_final() || job.state == machines::job::State::Stopping {
                    continue;
                }
                let tag = job.tag.as_deref();
                let of_attempt = tag
                    .and_then(StepTag::parse)
                    .map(|step| (step.unit, step.attempt))
                    .or_else(|| {
                        tag.and_then(CheckRunTag::parse)
                            .map(|run| (run.unit, run.attempt))
                    })
                    .or_else(|| {
                        tag.and_then(SessionJobTag::parse)
                            .map(|job| (job.unit, job.attempt))
                    });
                if of_attempt == Some((unit, attempt)) {
                    jobs.stop(job.id, KEEPER_ACTOR, STOPPED_AT_STOP_TIME, now)?;
                    tracing::info!(
                        name: "keeper.stopped_overrunning",
                        unit = unit.0,
                        attempt,
                        job = job.id.0,
                        "keeper.stopped_overrunning"
                    );
                }
            }
        }
        Ok(())
    }

    fn move_members(
        &mut self,
        run: &Run,
        seen: &mut BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<(), Error> {
        let Some(since) = run.build.as_ref().map(|build| build.since) else {
            return Ok(());
        };
        let why = format!(
            "it was started before the run moved to build {} at {since}, so it is started again from that build; its sessions keep running",
            self.build
        );
        for (member, found) in seen.iter_mut() {
            let Some(job) = found.jobs.last_mut() else {
                continue;
            };
            if job.state.is_final() || job.launched_at >= since {
                continue;
            }
            if let Some(stopped) = self.stop_member(run, *member, job, &why, now)? {
                *job = stopped;
            }
        }
        Ok(())
    }

    fn stop_member(
        &mut self,
        run: &Run,
        member: Member,
        job: &Job,
        why: &str,
        now: Timestamp,
    ) -> Result<Option<Job>, Error> {
        if job.state == machines::job::State::Stopping {
            return Ok(None);
        }
        let stopped = Jobs::new(self.store, self.os).stop(job.id, KEEPER_ACTOR, why, now)?;
        tracing::info!(
            name: "keeper.stopped",
            run = run.id.0,
            member = %member,
            job = job.id.0,
            why,
            "keeper.stopped"
        );
        Ok(Some(stopped))
    }

    fn bring_up(
        &mut self,
        run: &Run,
        member: Member,
        wanted: bool,
        seen: &mut BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<Option<Kept>, Error> {
        let found = seen.entry(member).or_default();
        if !wanted || found.alive() {
            return Ok(None);
        }
        let deaths = found.fast_deaths(run.upped_at);
        if deaths.len() >= FAST_DEATHS_TO_LEAVE_DOWN {
            let hows: Vec<String> = deaths.iter().map(|job| how_it_ended(job)).collect();
            let output = deaths
                .first()
                .map(|job| job.spec.output.display().to_string())
                .unwrap_or_default();
            let why = format!(
                "{member} died {} times within {:#} of starting ({}); its last output is in {output}. Fix it, then run up again to bring it back",
                deaths.len(),
                DIES_FAST_WITHIN,
                hows.join(", ")
            );
            Runs::new(self.store).leave_down(run.id, member.seat(), &why, || self.clock.now())?;
            return Ok(None);
        }
        let start = u32::try_from(found.jobs.len()).unwrap_or(u32::MAX) + 1;
        let tag = MemberTag {
            run: run.id,
            member,
            start,
        };
        let request = Request {
            tag: Some(tag.to_string()),
            ..(self.launch)(member, run)
        };
        let file = PathBuf::from(request.command.first().map_or("", String::as_str));
        let installed = (self.file_build)(&file)?;
        if installed != self.build {
            tracing::warn!(
                name: "keeper.another_build_installed",
                run = run.id.0,
                member = %member,
                file = %file.display(),
                installed = %installed,
                build = %self.build,
                "keeper.another_build_installed: the file it would start is build {installed} and this keeper is build {}, so it starts nothing and ends, and the keeper started in its place moves the run onto the installed build",
                self.build
            );
            return Ok(Some(Kept::AnotherBuildInstalled {
                run: run.id,
                file,
                installed,
            }));
        }
        std::fs::create_dir_all(&request.output_dir).map_err(|source| Error::Io {
            what: "create",
            path: request.output_dir.clone(),
            source,
        })?;
        let job = Jobs::new(self.store, self.os).launch(&request, KEEPER_ACTOR, now)?;
        tracing::info!(
            name: "keeper.started",
            run = run.id.0,
            member = %member,
            start,
            job = job.id.0,
            "keeper.started"
        );
        found.jobs.push(job);
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use tracker::RunId;

    use super::{Member, MemberTag};

    #[test]
    fn a_member_tag_reads_back_and_is_never_taken_for_a_step() {
        for member in [Member::Lane(3), Member::Lander] {
            let tag = MemberTag {
                run: RunId(7),
                member,
                start: 2,
            };
            assert_eq!(MemberTag::parse(&tag.to_string()), Some(tag));
            assert!(tag.to_string().starts_with(&MemberTag::of_run(RunId(7))));
            assert_eq!(crate::work::StepTag::parse(&tag.to_string()), None);
        }
        assert_eq!(
            MemberTag {
                run: RunId(7),
                member: Member::Lander,
                start: 1
            }
            .to_string(),
            "run7.m0.n1"
        );
        assert!(!"run71.m1.n1".starts_with(&MemberTag::of_run(RunId(7))));
        for bad in ["", "run7.m1", "run7.mx.n1", "t1.a2.s3"] {
            assert_eq!(MemberTag::parse(bad), None, "{bad}");
        }
    }
}
