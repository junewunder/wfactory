use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use jobs::{Ended, Job, Jobs};
use machines::Machine;
use os::Os;
use store::Store;
use tracker::{Acting, Run, Runs, STACK_LANDER_SEAT};

use crate::keeper::{GraceWatch, LANDER_SEAT, Member, MemberTag};
use crate::scope::Scopes;
use crate::wanted_members::{WantedMembers, held_by_lanes};
use crate::{Clock, Error, Setup, output_tail};

const LAST_LINES: usize = 5;

pub fn members_to_restart(
    store: &mut Store,
    os: &dyn Os,
    scopes: Option<&Scopes>,
    run: &Run,
    clock: &dyn Clock,
) -> Result<Vec<Member>, Error> {
    let now = clock.now();
    let held = held_by_lanes(store)?;
    let mut lanes_alive: BTreeSet<u32> = member_jobs(store, os, run.id)?
        .into_iter()
        .filter(|(_, job)| !job.state.is_final())
        .map(|(tag, _)| tag.seat)
        .filter(|seat| *seat != LANDER_SEAT && *seat < STACK_LANDER_SEAT)
        .collect();
    let past_grace = GraceWatch::default().past(run, clock);
    let as_it_is = WantedMembers {
        run,
        held: &held,
        lanes_alive: &lanes_alive,
        past_grace,
        now,
    };
    let started_next = as_it_is.lanes(store)?;
    lanes_alive.extend(started_next);
    let restarted = with_every_seat_restarted(run, now);
    let wanted = WantedMembers {
        run: &restarted,
        held: &held,
        lanes_alive: &lanes_alive,
        past_grace,
        now,
    };
    let mut members: BTreeSet<Member> =
        wanted.lanes(store)?.into_iter().map(Member::Lane).collect();
    if wanted.lander(store)? {
        members.insert(Member::Lander);
    }
    if wanted.stack_lander() {
        members.insert(Member::StackLander);
    }
    members.extend(wanted.scope_landers(store, scopes)?);
    Ok(members.into_iter().collect())
}

fn with_every_seat_restarted(run: &Run, now: Timestamp) -> Run {
    let restart = tracker::Restart {
        asked_at: now,
        by: String::new(),
        why: String::new(),
        old_process_ends_first: true,
    };
    Run {
        left_down: BTreeMap::new(),
        restarts: run
            .wanted_lanes()
            .map(|lane| (lane, restart.clone()))
            .collect(),
        ..run.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Returned {
    Back { job: String },
    NotYet { why: String },
    Failed { why: String },
}

pub struct Restarts {
    members: BTreeMap<Member, u32>,
    asked: tracker::RestartsAsked,
}

fn latest_start(jobs: &[(MemberTag, Job)], seat: u32) -> Option<&(MemberTag, Job)> {
    jobs.iter()
        .filter(|(tag, _)| tag.seat == seat)
        .max_by_key(|(tag, _)| tag.start)
}

fn member_jobs(
    store: &mut Store,
    os: &dyn Os,
    run: tracker::RunId,
) -> Result<Vec<(MemberTag, Job)>, Error> {
    Ok(Jobs::new(store, os)
        .tagged_from(&MemberTag::of_run(run))?
        .into_iter()
        .filter_map(|job| Some((MemberTag::parse(job.tag.as_deref()?)?, job)))
        .collect())
}

impl Restarts {
    pub fn ask(
        store: &mut Store,
        os: &dyn Os,
        run: &Run,
        members: Vec<Member>,
        acting: &Acting,
        now: Timestamp,
    ) -> Result<Restarts, Error> {
        let started = member_jobs(store, os, run.id)?;
        let names = members
            .iter()
            .map(|member| (member.seat(), member.to_string()))
            .collect();
        let asked = Runs::new(store)
            .acting(acting)
            .restart(run.id, &names, now)?;
        let members = members
            .into_iter()
            .map(|member| {
                let before = latest_start(&started, member.seat()).map_or(0, |(tag, _)| tag.start);
                (member, before)
            })
            .collect();
        Ok(Restarts { members, asked })
    }

    pub fn look(
        &self,
        store: &mut Store,
        os: &dyn Os,
    ) -> Result<BTreeMap<Member, Returned>, Error> {
        let run = Runs::new(store).get(self.asked.run)?;
        let jobs = member_jobs(store, os, run.id)?;
        self.members
            .iter()
            .map(|(member, before)| {
                let returned = self.returned(store, &run, &jobs, (member, *before))?;
                Ok((member.clone(), returned))
            })
            .collect()
    }

    fn returned(
        &self,
        store: &mut Store,
        run: &Run,
        jobs: &[(MemberTag, Job)],
        (member, before): (&Member, u32),
    ) -> Result<Returned, Error> {
        let seat = member.seat();
        let latest = latest_start(jobs, seat);
        if Runs::new(store).looked_since(&self.asked, seat)? {
            let job = latest.map(|(_, job)| job.name.to_string());
            return Ok(Returned::Back {
                job: job.unwrap_or_default(),
            });
        }
        if let Some(down) = run.left_down.get(&seat) {
            return Ok(Returned::Failed {
                why: down.why.clone(),
            });
        }
        let new = jobs
            .iter()
            .filter(|(tag, _)| tag.seat == seat && tag.start > before);
        for (_, job) in new {
            if let Some(why) = ended_before_it_looked(job)? {
                return Ok(Returned::Failed { why });
            }
        }
        if run.ended_at.is_some() {
            return Ok(Returned::Failed {
                why: format!("run {} ended meanwhile", run.id),
            });
        }
        let old_one_runs = latest.is_some_and(|(_, job)| !job.state.is_final());
        let why = match (run.asked_to_restart(seat), latest) {
            (Some(_), _) if old_one_runs && *member == Member::StackLander => String::from(
                "it finishes the gate it runs first, then ends, and the keeper starts it again",
            ),
            (Some(_), _) if old_one_runs => String::from("its old process has not ended yet"),
            (None, Some((tag, job))) if tag.start > before => format!(
                "its new process {} runs and has not run its first look yet; its output is in {}",
                job.name,
                job.spec.output.display()
            ),
            _ => String::from("the keeper has not started its new process yet"),
        };
        Ok(Returned::NotYet { why })
    }
}

fn ended_before_it_looked(job: &Job) -> Result<Option<String>, Error> {
    let Some(ending) = &job.ending else {
        return Ok(None);
    };
    match ending.ended {
        Ended::Stopped => return Ok(None),
        Ended::Exited { code } if code == i32::from(os::LOOK_AGAIN_EXIT) => return Ok(None),
        _ => {}
    }
    let output = output_tail(&job.spec.output)?;
    let lines: Vec<&str> = output.lines().collect();
    let last = lines[lines.len().saturating_sub(LAST_LINES)..].join("\n");
    let said = match last.trim() {
        "" => String::from("it printed nothing"),
        last => format!("it printed last:\n{last}"),
    };
    Ok(Some(format!(
        "its new process ended before its first look ({}), and {said}\nits output is in {}",
        ending.ended,
        job.spec.output.display()
    )))
}

pub(crate) fn says_it_looked(setup: &mut Setup<'_>) {
    let clock = setup.clock;
    let holder = setup.settings.holder.clone();
    if let Err(why) = looked(setup.store, setup.settings.run, &holder, || clock.now()) {
        tracing::warn!(name: "lane.first_look_not_recorded", holder, why = %why, "lane.first_look_not_recorded");
    }
}

fn looked(
    store: &mut Store,
    kept_by: Option<tracker::RunId>,
    holder: &str,
    stamp: impl FnOnce() -> Timestamp,
) -> Result<(), Error> {
    let Some(member) = Member::named(store, holder)? else {
        return Ok(());
    };
    let run = match kept_by {
        None if !member.is_lane() => Runs::new(store).open_run()?.map(|run| run.id),
        kept_by => kept_by,
    };
    if let Some(run) = run {
        Runs::new(store).ran_its_first_look(run, member.seat(), holder, stamp)?;
    }
    Ok(())
}
