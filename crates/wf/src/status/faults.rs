use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use os::Os;
use serde::{Deserialize, Serialize};
use store::Store;
use strum::IntoEnumIterator;
use tracker::{Run, Tracker};

use super::queue::LaneClaims;
use super::{FailedLookLine, FetchedBase, GithubSignIn, Landers, NeedsTheOwner, RoomLine, Status};

const IDLE_LIMIT: SignedDuration = SignedDuration::from_mins(10);
const ROOM_LIMIT: SignedDuration = SignedDuration::from_mins(10);
const SHORT_QUEUE_LIMIT: SignedDuration = SignedDuration::from_mins(10);
const GITHUB_LIMIT: SignedDuration = SignedDuration::from_hours(1);
const RUNS_THAT_SHOW_A_LENGTH: usize = 3;
const TIMES_THE_LONGEST: i32 = 2;
const NEXT_TO_NO_WORK: std::time::Duration = std::time::Duration::from_secs(1);
const LOW_DISK: &str = "low_disk";
const IDLE_WITH_WORK: &str = "idle_with_work";
const FACTORY_HOLD: &str = "factory_hold";
const QUEUE_SHORT: &str = "queue_short";
const LANDING_STOPPED: &str = "landing_stopped";
const MACHINE_OVERLOADED: &str = "machine_overloaded";
const STRANDED: &str = "stranded:";
const SIGN_IN_REFUSED: &str = "sign_in:";
const SERVICE_MANAGER_SLOW: &str = "service_manager_slow";
const KEEPER_FAILING: &str = "keeper_failing:";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Fault {
    pub key: String,
    pub since: Timestamp,
    pub reason: String,
}

impl Fault {
    pub(super) fn waits_on_the_owner(&self) -> bool {
        self.key == LOW_DISK
            || self.key == SERVICE_MANAGER_SLOW
            || self.key.starts_with(STRANDED)
            || self.key.starts_with(SIGN_IN_REFUSED)
            || self.key.starts_with(KEEPER_FAILING)
    }
}

#[derive(Debug)]
pub(super) struct Evidence {
    pub(super) now: Timestamp,
    landing_limit: SignedDuration,
    pub(super) github_since: Option<Timestamp>,
    pub(super) outage_since: Option<Timestamp>,
    pub(super) sign_ins_refused: Vec<(lane::Plan, lane::SignInRefused)>,
    quiet_since: Option<Timestamp>,
    pub(super) low_since: Option<Timestamp>,
    stranded_since: Option<Timestamp>,
    left_down: Vec<(lane::Member, tracker::LeftDown)>,
    unlanded: Vec<lane::Unlanded>,
    late_and_not_over: Vec<lane::NotOver>,
    last_landing: Option<Timestamp>,
    left_the_queue: Vec<Timestamp>,
    outlasting: Vec<Fault>,
    stack_check: Option<lane::CannotRun>,
    settle_command: Option<lane::CannotRun>,
    overload: Option<tracker::Overload>,
    pub(super) messages_not_taken: Option<tracker::MessagesNotTaken>,
    pub(super) lane_claims: Option<LaneClaims>,
    failing_keepers: Vec<Fault>,
    keepers_not_judged: Vec<String>,
    slow_manager: Option<os::SlowManager>,
}

impl Evidence {
    pub(super) fn read(
        store: &mut Store,
        os: &dyn Os,
        now: Timestamp,
        landers: &Landers<'_>,
        run: Option<&Run>,
        owner: &NeedsTheOwner,
        disk: &jobs::DiskSpace,
    ) -> anyhow::Result<Self> {
        let mut left_down = Vec::new();
        let mut quiet_since = None;
        let mut unlanded = Vec::new();
        let mut left_the_queue = Vec::new();
        let mut lane_claims = None;
        let mut overload = None;
        if let Some(run) = run {
            for (&seat, down) in &run.left_down {
                let member = lane::Member::in_seat(store, seat)?;
                left_down.push((member, down.clone()));
            }
            let latest: Option<i64> = store.sql()?.query_row(
                "SELECT max(at) FROM (SELECT max(at) AS at FROM transition WHERE machine = 'unit' AND event NOT IN ('note', 'edit')
                 UNION ALL SELECT max(ended_at) FROM lane_wait)",
                [],
                |row| row.get(0),
            )?;
            quiet_since = Some(run.upped_at)
                .max(latest.map(Timestamp::from_millisecond).transpose()?)
                .max(lane::claims_last_held_at(
                    store.state_dir(),
                    run,
                    now,
                    &jiff::tz::TimeZone::system(),
                ));
            unlanded = lane::unlanded(store, now)?;
            unlanded.retain(|unit| unit.seen_unlanded_at >= run.started_at);
            left_the_queue = left_the_queue_since(store, run)?;
            overload = tracker::overload(store.sql()?, run.id)?;
            lane_claims = Some(LaneClaims::in_run(store, run, now)?);
        }
        let mut late_and_not_over = lane::not_over(store)?;
        late_and_not_over.retain(|passed| {
            now.duration_since(passed.could_land_since()) >= landers.landing_limit
        });
        let last_landing = match late_and_not_over.as_slice() {
            [] => None,
            _ => lane::last_landing_of_any(store)?
                .max(landers.fetched_base.and_then(FetchedBase::last_moved)),
        };
        let stranded = owner.stranded_run.as_ref().map(|s| s.run.0);
        let disk_unread = matches!(disk, jobs::DiskSpace::Unknown { .. });
        let failing_keepers = lane::failing_keepers(os, now).ok();
        let previous = if owner.low_disk
            || disk_unread
            || stranded.is_some()
            || failing_keepers.is_none()
        {
            last_observation(store).unwrap_or_else(|error| {
                tracing::warn!(name: "status.observation_unread", why = %error, "status.observation_unread");
                Observation::default()
            })
        } else {
            Observation::default()
        };
        let low_since = owner.low_disk.then_some(previous.low_since.unwrap_or(now));
        let stranded_since = stranded.map(|id| {
            previous
                .stranded_since
                .filter(|_| previous.stranded == Some(id))
                .unwrap_or(now)
        });
        let last_low_since = if disk_unread {
            previous.low_since
        } else {
            low_since
        };
        let own_keeper = crate::up::keeper_name(store)?;
        let mut keepers_not_judged = Vec::new();
        let failing_keepers: Vec<Fault> = match failing_keepers {
            Some(failing) => failing
                .iter()
                .filter(|keeper| stranded.is_none() || keeper.name != own_keeper)
                .map(keeper_failing)
                .collect(),
            None => {
                keepers_not_judged = previous.keepers_failing;
                Vec::new()
            }
        };
        let last_keepers_failing: Vec<&String> = failing_keepers
            .iter()
            .map(|fault| &fault.key)
            .chain(&keepers_not_judged)
            .collect();
        tracing::info!(
            name: "status.observed",
            keepers_failing = serde_json::to_string(&last_keepers_failing)?,
            low_since = last_low_since.map(|at| at.to_string()),
            stranded,
            stranded_since = stranded_since.map(|at| at.to_string()),
            "status.observed"
        );
        Ok(Self {
            now,
            landing_limit: landers.landing_limit,
            github_since: None,
            outage_since: None,
            sign_ins_refused: Vec::new(),
            quiet_since,
            low_since,
            stranded_since,
            left_down,
            unlanded,
            late_and_not_over,
            last_landing,
            left_the_queue,
            outlasting: outlasting(store, os, now)?,
            stack_check: lane::stack_check(store.state_dir()).cannot_run().cloned(),
            settle_command: lane::settle_command(store.state_dir())
                .cannot_run()
                .cloned(),
            overload,
            messages_not_taken: None,
            lane_claims,
            failing_keepers,
            keepers_not_judged,
            slow_manager: slow_manager_with_what_it_holds(os),
        })
    }
}

fn slow_manager_with_what_it_holds(os: &dyn Os) -> Option<os::SlowManager> {
    let mut slow = lane::slow_manager(os)?;
    if let Ok(units) = os.units_held() {
        slow.units = Some(units);
    }
    Some(slow)
}

fn outlasting(store: &mut Store, os: &dyn Os, now: Timestamp) -> anyhow::Result<Vec<Fault>> {
    let mut running = Vec::new();
    for state in machines::job::State::iter().filter(|state| !state.is_final()) {
        running.extend(jobs::Jobs::new(store, os).list(Some(state))?);
    }
    running.sort_by_key(|job| job.id);
    let mut faults = Vec::new();
    for job in running {
        let Some(tag) = job.tag.as_deref() else {
            continue;
        };
        let Some((unit, _)) = lane::attempt_of_job(tag) else {
            continue;
        };
        if lane::ended_by_its_silence_limit(store, tag)? {
            continue;
        }
        let mut jobs = jobs::Jobs::new(store, os);
        let earlier = jobs.lengths_of_good_runs_before(&job)?;
        let (Some(&shortest), Some(&longest)) = (earlier.iter().min(), earlier.iter().max()) else {
            continue;
        };
        let limit = longest * TIMES_THE_LONGEST;
        if earlier.len() < RUNS_THAT_SHOW_A_LENGTH
            || now <= job.launched_at + limit
            || jobs.observe(job.id, now)?.state.is_final()
            || jobs.folder_wait(job.id)?.is_some()
        {
            continue;
        }
        let waited = jobs.waited_for_folders(job.id, now)?;
        let slept = job.asleep(os);
        let since = job.launched_at + waited + slept + limit;
        if now <= since {
            continue;
        }
        let waited_first = if whole_seconds(waited).is_zero() {
            String::new()
        } else {
            format!(
                ", not counting {:#} it waited for a build folder",
                whole_seconds(waited)
            )
        };
        let slept_meanwhile = if whole_seconds(slept).is_zero() {
            String::new()
        } else {
            format!(
                ", not counting {:#} the machine slept",
                whole_seconds(slept)
            )
        };
        let did_nothing = os
            .cpu_used(&job.name)
            .ok()
            .flatten()
            .filter(|used| *used < NEXT_TO_NO_WORK)
            .map(|used| {
                format!(
                    " It has done nothing: it used {:.2} seconds of processor time and waits for no build folder, which is what a hang looks like.",
                    used.as_secs_f64()
                )
            })
            .unwrap_or_default();
        let title = Tracker::new(store).show(unit)?.0.title;
        faults.push(Fault {
            key: format!("outlasting:{}", job.name),
            since,
            reason: format!(
                "{title:?} (unit {unit}) has run `{}` for {:#}{waited_first}{slept_meanwhile}, more than twice the longest of its last {} good runs, which took {:#} to {:#}.{did_nothing}",
                job.spec.command.join(" "),
                whole_seconds(job.ran_so_far(os, now) - waited),
                earlier.len(),
                whole_seconds(shortest),
                whole_seconds(longest)
            ),
        });
    }
    Ok(faults)
}

fn whole_seconds(ran: SignedDuration) -> SignedDuration {
    SignedDuration::from_secs(ran.as_secs())
}

fn left_the_queue_since(store: &Store, run: &Run) -> anyhow::Result<Vec<Timestamp>> {
    let times: Vec<i64> = store
        .sql()?
        .prepare(
            "SELECT max(transition.at) AS left_at FROM transition JOIN unit ON unit.id = transition.subject
             WHERE transition.machine = 'unit' AND transition.from_state = 'queued'
               AND transition.to_state != 'queued' AND unit.state != 'queued' AND transition.at > ?1
             GROUP BY unit.id ORDER BY left_at DESC LIMIT ?2",
        )?
        .query_map(
            (run.upped_at.as_millisecond(), run.lanes),
            |row| row.get(0),
        )?
        .collect::<Result<_, _>>()?;
    Ok(times
        .into_iter()
        .map(Timestamp::from_millisecond)
        .collect::<Result<_, _>>()?)
}

#[derive(Default, Deserialize)]
struct Observation {
    low_since: Option<Timestamp>,
    stranded: Option<i64>,
    stranded_since: Option<Timestamp>,
    #[serde(default, deserialize_with = "keys_in_a_field")]
    keepers_failing: Vec<String>,
}

fn keys_in_a_field<'de, D: serde::Deserializer<'de>>(field: D) -> Result<Vec<String>, D::Error> {
    let keys = String::deserialize(field)?;
    serde_json::from_str(&keys).map_err(serde::de::Error::custom)
}

fn last_observation(store: &Store) -> anyhow::Result<Observation> {
    let log = crate::logging::log_path(store.state_dir());
    let reader = logdb::Reader::open(&log, None)?;
    let mut events = reader.events(&logdb::Filter {
        name: Some("status.observed".to_owned()),
        limit: 1,
        ..Default::default()
    })?;
    match events.pop() {
        Some(event) => Ok(Observation::deserialize(&event.fields)?),
        None => Ok(Observation::default()),
    }
}

pub(super) fn standing(status: &Status) -> Vec<Fault> {
    let evidence = &status.evidence;
    let mut faults = Vec::new();
    faults.extend(low_disk(status));
    faults.extend(idle_with_work(status));
    faults.extend(factory_hold(status));
    faults.extend(
        status
            .waits
            .room
            .iter()
            .filter_map(|wait| room(wait, evidence.now)),
    );
    faults.extend(github(evidence));
    faults.extend(github_outage(evidence));
    faults.extend(
        evidence
            .sign_ins_refused
            .iter()
            .filter(|_| status.run.is_some())
            .map(sign_in_refused),
    );
    faults.extend(
        status
            .needs_the_owner
            .github_sign_in
            .as_ref()
            .map(github_sign_in),
    );
    faults.extend(evidence.left_down.iter().map(left_down));
    faults.extend(stranded(status));
    faults.extend(evidence.stack_check.as_ref().map(stack_check));
    faults.extend(evidence.settle_command.as_ref().map(settle_command));
    faults.extend(finished_not_landing(status));
    faults.extend(landing_stopped(status));
    faults.extend(queue_short(status));
    faults.extend(evidence.overload.as_ref().map(machine_overloaded));
    faults.extend(evidence.messages_not_taken.as_ref().map(messages_not_taken));
    faults.extend(evidence.outlasting.iter().cloned());
    faults.extend(evidence.failing_keepers.iter().cloned());
    faults.extend(evidence.slow_manager.as_ref().map(service_manager_slow));
    faults
}

pub(super) fn not_judged(status: &Status) -> Vec<String> {
    let work_unread = status.queue.not_all_read;
    let mut keys = status.evidence.keepers_not_judged.clone();
    if matches!(status.disk, jobs::DiskSpace::Unknown { .. }) && status.evidence.low_since.is_none()
    {
        keys.push(LOW_DISK.to_owned());
    }
    if work_unread && idle_since(status).is_some() && idle_with_work(status).is_none() {
        keys.push(IDLE_WITH_WORK.to_owned());
    }
    if work_unread
        && run_with_an_idle_lane(status).is_some()
        && status
            .queue
            .factory_holds_since
            .is_some_and(|since| idles_too_long(status, since))
    {
        keys.push(FACTORY_HOLD.to_owned());
    }
    if work_unread
        && run_that_needs_a_queue(status).is_some_and(|run| status.lanes_that_claim(run) > 0)
    {
        keys.push(QUEUE_SHORT.to_owned());
    }
    keys
}

pub(super) fn not_over(status: &Status) -> Vec<String> {
    let evidence = &status.evidence;
    let landing_may_still_be_stopped = !evidence.late_and_not_over.is_empty()
        && evidence
            .last_landing
            .is_none_or(|at| evidence.now.duration_since(at) >= evidence.landing_limit);
    evidence
        .late_and_not_over
        .iter()
        .map(|passed| not_landing_key(passed.pull_request))
        .chain(landing_may_still_be_stopped.then(|| LANDING_STOPPED.to_owned()))
        .filter(|key| status.faults.iter().all(|fault| fault.key != *key))
        .collect()
}

fn idles_too_long(status: &Status, since: Timestamp) -> bool {
    status.evidence.now.duration_since(since) >= IDLE_LIMIT
}

fn idle_since(status: &Status) -> Option<(&Run, Timestamp)> {
    let since = status.evidence.quiet_since?;
    let run = run_with_an_idle_lane(status)?;
    idles_too_long(status, since).then_some((run, since))
}

fn run_with_an_idle_lane(status: &Status) -> Option<&Run> {
    let now = status.evidence.now;
    let run = status.run.as_ref()?;
    if run.ended_at.is_some()
        || run.past_until(now)
        || status.holds_claims()
        || status.evidence.github_since.is_some()
        || status.evidence.outage_since.is_some()
        || status.waits.paused.iter().any(|pause| {
            pause.until > now
                || status
                    .lanes
                    .iter()
                    .any(|lane| lane.running && lane.lane == pause.lane)
        })
        || !status.lanes.iter().any(|lane| {
            lane.running
                && lane.unit.is_none()
                && !status.waits.room.iter().any(|wait| wait.lane == lane.lane)
                && !status
                    .waits
                    .builds
                    .iter()
                    .any(|wait| wait.lane == lane.lane)
        })
    {
        return None;
    }
    Some(run)
}

fn idle_with_work(status: &Status) -> Option<Fault> {
    let (run, since) = idle_since(status)?;
    let filter = tracker::LabelFilter::only(&run.only);
    let work = if let Some(unit) = status
        .queue
        .takeable
        .iter()
        .find(|unit| filter.takes(&unit.labels))
    {
        format!("{:?} (unit {}) is takeable", unit.title, unit.unit)
    } else {
        let issue = status
            .queue
            .new
            .iter()
            .filter(|_| !status.queue.from_earlier)
            .find(|issue| filter.takes(std::slice::from_ref(&issue.label)))?;
        format!("{:?} ({}) has no unit yet", issue.title, issue.key)
    };
    Some(Fault {
        key: IDLE_WITH_WORK.into(),
        since,
        reason: match why_none_is_taken(status) {
            Some(why) => format!("A running lane is idle while {work}. {why}"),
            None => format!("A running lane is idle while {work}."),
        },
    })
}

fn why_none_is_taken(status: &Status) -> Option<String> {
    if let Some(full) = &status.landing_queue_full {
        return Some(format!("The cause: {}.", full.says()));
    }
    status
        .lanes
        .iter()
        .filter(|lane| lane.is_idle())
        .find_map(|lane| status.failed_look_of(&lane.lane))
        .map(FailedLookLine::cause)
}

fn github_sign_in(sign_in: &GithubSignIn) -> Fault {
    Fault {
        key: format!("{SIGN_IN_REFUSED}github"),
        since: sign_in.since,
        reason: sign_in.says(),
    }
}

fn factory_hold(status: &Status) -> Option<Fault> {
    let run = run_with_an_idle_lane(status)?;
    let queue = &status.queue;
    let filter = tracker::LabelFilter::only(&run.only);
    if queue.not_all_read || queue.under(&filter).total() > 0 {
        return None;
    }
    let held: Vec<_> = queue
        .held_by_factory
        .iter()
        .filter(|held| filter.takes(&held.labels))
        .collect();
    let first = held.iter().min_by_key(|held| held.since)?;
    let others = match held.len() - 1 {
        0 => String::new(),
        1 => String::from(" and 1 other issue"),
        others => format!(" and {others} other issues"),
    };
    idles_too_long(status, first.since).then(|| Fault {
        key: FACTORY_HOLD.into(),
        since: first.since,
        reason: format!(
            "A running lane is idle with nothing to take while the factory holds {:?} ({}){others}. The first waits on {}. The hold ends once the factory no longer gives that reason, and take by key in a session someone opened passes it. A hook given to IssueQueue::holds that must never idle a lane leaves one takeable issue free.",
            first.title, first.key, first.why
        ),
    })
}

fn not_landing_key(pull_request: u32) -> String {
    format!("finished_not_landing:{pull_request}")
}

fn late(evidence: &Evidence) -> impl Iterator<Item = &lane::Unlanded> {
    evidence.unlanded.iter().filter(|unit| {
        unit.seen_unlanded_at
            .duration_since(unit.could_land_since())
            >= evidence.landing_limit
    })
}

fn landed_since_it_passed(evidence: &Evidence, unit: &lane::Unlanded) -> bool {
    evidence
        .last_landing
        .is_some_and(|landed| landed > unit.could_land_since())
}

fn check_the_lander(status: &Status) -> &'static str {
    if status.run.as_ref().is_some_and(|run| run.stack_lander) {
        "This run keeps the stack lander that lands them: check that it is up and not stuck."
    } else if status.no_stack_lander {
        "This run keeps no stack lander: check that one runs on another machine or was started by hand, and is not stuck."
    } else {
        "Check that what lands them, the stack lander or else the lanes, runs and is not stuck."
    }
}

fn add_the_missing_check(unit: &lane::Unlanded) -> Option<String> {
    let no_check = unit.no_check.as_ref()?;
    let what_ends_it = match no_check.merges {
        lane::Merges::StackLander => {
            "which the stack lander takes only once the gate's status passes. To end this, give the factory a last check that posts the status name given to the stack lander. A CI workflow alone is not enough."
        }
        lane::Merges::Factory | lane::Merges::Project => {
            "which lands only once one passes. To end this, add a CI workflow that runs on pull requests, or give the factory a last check that posts a commit status."
        }
    };
    Some(format!(
        "wf has asked GitHub since {}, and no check has reported on #{}, {what_ends_it}",
        crate::up::local_time(no_check.since),
        unit.pull_request
    ))
}

fn finished_not_landing(status: &Status) -> Vec<Fault> {
    late(&status.evidence)
        .map(|unit| {
            let others_landed = landed_since_it_passed(&status.evidence, unit);
            let others = if others_landed {
                "Other work has landed since."
            } else {
                "This factory has seen nothing else land since."
            };
            let what_to_do = add_the_missing_check(unit)
                .or_else(|| (!others_landed).then(|| check_the_lander(status).to_owned()))
                .map(|advice| format!(" {advice}"))
                .unwrap_or_default();
            let after = match unit.reviewed_at {
                Some(reviewed_at) if reviewed_at > unit.passed_at => "its wait for a review ended",
                _ => "first passing the gate",
            };
            Fault {
                key: not_landing_key(unit.pull_request),
                since: unit.could_land_since(),
                reason: format!(
                    "#{} {:?} (unit {}) has not landed {} minutes after {after}. {} {others}{what_to_do}",
                    unit.pull_request,
                    unit.title,
                    unit.unit,
                    status.evidence.landing_limit.as_mins(),
                    unit.sent_back,
                ),
            }
        })
        .collect()
}

fn landing_stopped(status: &Status) -> Option<Fault> {
    let evidence = &status.evidence;
    let run = status.run.as_ref()?;
    let landed = evidence.last_landing?;
    let its_own_fault_says_check_the_lander =
        |unit: &lane::Unlanded| unit.no_check.is_none() && !landed_since_it_passed(evidence, unit);
    if status.landing_stalled.is_some() || late(evidence).any(its_own_fault_says_check_the_lander) {
        return None;
    }
    let (since, unit) = late(evidence)
        .filter(|unit| landed_since_it_passed(evidence, unit))
        .map(|unit| (landed.max(unit.waits_since).max(run.started_at), unit))
        .filter(|(since, unit)| {
            unit.seen_unlanded_at.duration_since(*since) >= evidence.landing_limit
        })
        .min_by_key(|(since, unit)| (unit.no_check.is_some(), *since))?;
    Some(Fault {
        key: LANDING_STOPPED.into(),
        since,
        reason: format!(
            "Work landed after #{} {:?} (unit {}) first passed the gate, but for {} minutes now nothing has landed while it waits. {}",
            unit.pull_request,
            unit.title,
            unit.unit,
            evidence.landing_limit.as_mins(),
            add_the_missing_check(unit).unwrap_or_else(|| check_the_lander(status).to_owned())
        ),
    })
}

fn run_that_needs_a_queue(status: &Status) -> Option<&Run> {
    status
        .run
        .as_ref()
        .filter(|run| run.only.is_empty() && !run.mine && !status.holds_claims())
}

fn queue_short(status: &Status) -> Option<Fault> {
    let evidence = &status.evidence;
    let run = run_that_needs_a_queue(status)?;
    let work = status.work_for_lanes()?;
    let missing = work
        .lanes
        .checked_sub(work.dry.takeable + work.passed_over + 1)?;
    if run.until.is_some_and(|stop| !work.dry.before(stop)) {
        return None;
    }
    let since = *evidence
        .left_the_queue
        .get(missing)
        .unwrap_or(&run.upped_at);
    (evidence.now.duration_since(since) >= SHORT_QUEUE_LIMIT).then(|| Fault {
        key: QUEUE_SHORT.into(),
        since,
        reason: format!(
            "The queue holds {}{} for {}: approve or add work, or run fewer lanes.",
            work.units_and_issues(),
            work.and_passed_over(),
            work.running_lanes()
        ),
    })
}

fn room(wait: &RoomLine, now: Timestamp) -> Option<Fault> {
    (now.duration_since(wait.since) >= ROOM_LIMIT).then(|| Fault {
        key: format!("room:{}", wait.lane),
        since: wait.since,
        reason: format!(
            "{} is waiting for {} to start {:?} (unit {}).",
            wait.lane,
            wait.on(),
            wait.title,
            wait.unit
        ),
    })
}

fn github(evidence: &Evidence) -> Option<Fault> {
    let since = evidence.github_since?;
    (evidence.now.duration_since(since) >= GITHUB_LIMIT).then(|| Fault {
        key: "github".into(),
        since,
        reason: "GitHub is refusing calls because of its rate limit.".into(),
    })
}

fn github_outage(evidence: &Evidence) -> Option<Fault> {
    let since = evidence.outage_since?;
    (evidence.now.duration_since(since) >= GITHUB_LIMIT).then(|| Fault {
        key: "github_outage".into(),
        since,
        reason: "GitHub keeps answering with server errors or cannot be reached.".into(),
    })
}

fn sign_in_refused((plan, refused): &(lane::Plan, lane::SignInRefused)) -> Fault {
    Fault {
        key: format!("{SIGN_IN_REFUSED}{}", plan.name()),
        since: refused.since,
        reason: format!(
            "{} refuses the sign-in its sessions use ({}): {}. Its lanes try again at least every {} minutes.",
            plan.name(),
            refused.why,
            plan.how_to_sign_in(),
            lane::LONGEST_OUTAGE_WAIT.as_mins()
        ),
    }
}

fn low_disk(status: &Status) -> Option<Fault> {
    let refused: Vec<String> = status
        .not_written
        .iter()
        .filter(|record| record.write_was_refused)
        .map(super::NotWritten::says)
        .collect();
    let why = if refused.is_empty() {
        String::from("Free space is below the disk warning floor.")
    } else {
        format!(
            "The state directory takes no more writes: {}. Its disk is full, over a quota or failing.",
            refused.join(", and ")
        )
    };
    Some(Fault {
        key: LOW_DISK.into(),
        since: status.evidence.low_since?,
        reason: format!("{why} status --disk measures what the factory keeps."),
    })
}

fn left_down((member, down): &(lane::Member, tracker::LeftDown)) -> Fault {
    Fault {
        key: format!("left_down:{member}"),
        since: down.at,
        reason: format!("{member} was left down because {:?}.", down.why),
    }
}

fn stack_check(last: &lane::CannotRun) -> Fault {
    Fault {
        key: "stack_check".into(),
        since: last.since,
        reason: format!(
            "The stack lander's check cannot run on this machine: it gave no verdict on the branch by itself either ({}). Nothing lands here until it does. The wait before each try grows to {} minutes; a stack lander stopped and started again tries at once.",
            last.why,
            lane::LONGEST_STACK_CHECK_WAIT.as_mins()
        ),
    }
}

fn settle_command(last: &lane::CannotRun) -> Fault {
    Fault {
        key: "settle_command".into(),
        since: last.since,
        reason: format!(
            "The command that settles conflicts for the stack lander could not run when it was last tried ({}). Conflicts wait for it for {} minutes, and then go to their lanes until it settles one. The wait before each try grows to {} minutes; a stack lander stopped and started again tries at once.",
            last.why,
            lane::CONFLICTS_WAIT_FOR_THE_COMMAND.as_mins(),
            lane::LONGEST_SETTLE_COMMAND_WAIT.as_mins()
        ),
    }
}

fn machine_overloaded(overload: &tracker::Overload) -> Fault {
    Fault {
        key: MACHINE_OVERLOADED.into(),
        since: overload.since,
        reason: overload.says.clone(),
    }
}

fn messages_not_taken(not_taken: &tracker::MessagesNotTaken) -> Fault {
    let others = match not_taken.messages {
        0 | 1 => String::new(),
        messages => format!(" and {} more", messages - 1),
    };
    Fault {
        key: "messages_not_taken".into(),
        since: not_taken.since,
        reason: format!(
            "The factory's sender has not taken a message for its operator, {:?}{others}. It last failed with {:?}. The keeper of an open run tries again, at least every {} minutes, and the run goes on meanwhile.",
            not_taken.first,
            not_taken.why,
            tracker::LONGEST_MESSAGE_PAUSE.as_mins()
        ),
    }
}

fn keeper_failing(keeper: &lane::FailingKeeper) -> Fault {
    Fault {
        key: format!("{KEEPER_FAILING}{}", keeper.name),
        since: keeper.since,
        reason: keeper.says_with_its_last_output(),
    }
}

fn service_manager_slow(slow: &os::SlowManager) -> Fault {
    Fault {
        key: SERVICE_MANAGER_SLOW.into(),
        since: slow.since,
        reason: lane::says_slow_manager(slow),
    }
}

fn stranded(status: &Status) -> Option<Fault> {
    let run = status.needs_the_owner.stranded_run.as_ref()?;
    Some(Fault {
        key: format!("{STRANDED}{}", run.run),
        since: status.evidence.stranded_since?,
        reason: format!(
            "Run {} is stranded because its build cannot read schema {}.",
            run.run, run.schema
        ),
    })
}
