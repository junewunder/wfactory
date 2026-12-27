use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use anyhow::bail;
use jiff::Timestamp;
use jobs::Jobs;
use lane::{LANDER_SEAT, Member, MemberTag};
use machines::unit::State;
use os::{Observed, Os};
use serde_json::Value;
use store::Store;
use tracker::{
    LaneWait, Need, On, Run, Runs, STACK_LANDER_SEAT, Tracker, Unit, UnitId, Waiting, WaitsOn,
};

pub const SETTLE: Duration = Duration::from_secs(10);

pub type OnDefaultBranch<'a> = &'a dyn Fn(&str) -> anyhow::Result<bool>;

pub struct World<'a> {
    pub store: Store,
    pub os: &'a dyn Os,
    pub repo: &'a Path,
    pub on_default_branch: OnDefaultBranch<'a>,
    pub removed: &'a dyn Fn(&str) -> bool,
    pub seeded: &'a [&'a str],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stands {
    Done,
    Removed(String),
    StillMoving(String),
    NeedsAPerson(String),
    Unexplained(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judged {
    pub id: UnitId,
    pub title: String,
    pub state: State,
    pub attempt: u32,
    pub stands: Stands,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verdict {
    pub units: Vec<Judged>,
    pub vanished: Vec<String>,
    pub left_down: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Amiss {
    LaneIdle(u32),
    NoLaneRuns,
    NoLanderRuns,
    Takeable(UnitId),
    HolderGone(UnitId),
    OnNoBranch(UnitId, String),
}

fn is_a_lane(seat: u32) -> bool {
    seat != LANDER_SEAT && seat < STACK_LANDER_SEAT
}

struct Snapshot {
    now: Timestamp,
    units: Vec<Unit>,
    needs: Vec<Need>,
    waits: BTreeMap<UnitId, Waiting>,
    moving: BTreeSet<UnitId>,
    run: Option<Run>,
    live: BTreeSet<u32>,
    paused: Vec<LaneWait>,
    amiss: BTreeSet<Amiss>,
}

#[derive(Default)]
pub struct Watch {
    throughout: Option<BTreeSet<Amiss>>,
}

impl World<'_> {
    fn at_one_moment<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        self.store.sql()?.execute_batch("BEGIN")?;
        let found = read(self);
        self.store.sql()?.execute_batch("COMMIT")?;
        found
    }

    fn live_seats(&mut self, run: &Run) -> anyhow::Result<BTreeSet<u32>> {
        let latest: BTreeMap<u32, jobs::Job> = Jobs::new(&mut self.store, self.os)
            .tagged_from(&MemberTag::of_run(run.id))?
            .into_iter()
            .filter_map(|job| Some((MemberTag::parse(job.tag.as_deref()?)?.seat, job)))
            .collect();
        let mut live = BTreeSet::new();
        for (seat, job) in latest {
            match self.os.observe(&job.name) {
                Observed::Starting | Observed::Running { .. } => {
                    live.insert(seat);
                }
                Observed::Absent
                | Observed::NotStarted
                | Observed::Ended(_)
                | Observed::Lost { .. } => {}
                Observed::Unknown { why } => {
                    bail!(
                        "cannot tell whether the service {} is live: {why}",
                        job.name
                    )
                }
            }
        }
        Ok(live)
    }

    fn snapshot(&mut self, now: Timestamp) -> anyhow::Result<Snapshot> {
        let run = Runs::new(&mut self.store).open_run()?;
        let live = match &run {
            Some(run) => self.live_seats(run)?,
            None => BTreeSet::new(),
        };
        let tracker = Tracker::new(&mut self.store);
        let units = tracker.list(None)?;
        let claimable = tracker.claimable(now)?;
        let needs = tracker.all_needs(now)?;
        let moving = tracker.moving(now)?;
        let waits = tracker
            .waits(now)?
            .into_iter()
            .map(|waiting| (waiting.unit, waiting))
            .collect();
        let paused = tracker::open_lane_waits(self.store.sql()?)?
            .into_iter()
            .filter(|wait| wait.waits_on == WaitsOn::Usage)
            .collect();
        let mut snapshot = Snapshot {
            now,
            units,
            needs,
            waits,
            moving,
            run,
            live,
            paused,
            amiss: BTreeSet::new(),
        };
        snapshot.amiss = snapshot.amiss_here(&claimable);
        for unit in &snapshot.units {
            if matches!(unit.state, State::Done | State::Dropped) {
                continue;
            }
            for commit in lane::sessions_work_on_no_branch(&self.store, self.repo, unit.id)? {
                snapshot.amiss.insert(Amiss::OnNoBranch(unit.id, commit));
            }
        }
        Ok(snapshot)
    }
}

impl Snapshot {
    fn live_lanes(&self) -> impl Iterator<Item = u32> {
        self.live.iter().copied().filter(|seat| is_a_lane(*seat))
    }

    fn holds_nothing(&self, lane: u32) -> bool {
        let holder = tracker::lane_holder(lane);
        self.units
            .iter()
            .all(|unit| unit.holder.as_deref() != Some(holder.as_str()))
    }

    fn may_claim(&self, lane: u32) -> bool {
        let holder = tracker::lane_holder(lane);
        self.run
            .as_ref()
            .is_some_and(|run| run.stops_claiming(lane, self.now).is_none())
            && self.paused.iter().all(|wait| wait.holder != holder)
    }

    fn holder_is_live(&self, holder: &str) -> bool {
        self.live_lanes()
            .any(|lane| tracker::lane_holder(lane) == holder)
    }

    fn amiss_here(&self, claimable: &BTreeSet<UnitId>) -> BTreeSet<Amiss> {
        let mut amiss: BTreeSet<Amiss> = self
            .live_lanes()
            .filter(|lane| self.holds_nothing(*lane) && self.may_claim(*lane))
            .map(Amiss::LaneIdle)
            .collect();
        if self.live_lanes().next().is_none() {
            amiss.insert(Amiss::NoLaneRuns);
        }
        if !self.live.contains(&LANDER_SEAT) {
            amiss.insert(Amiss::NoLanderRuns);
        }
        for unit in &self.units {
            let ready = self.waits.get(&unit.id).is_some_and(|wait| wait.over);
            if claimable.contains(&unit.id) || ready {
                amiss.insert(Amiss::Takeable(unit.id));
            }
            let lapsed = unit.lease_until.is_some_and(|until| until <= self.now);
            if let Some(holder) = &unit.holder
                && lapsed
                && !self.holder_is_live(holder)
            {
                amiss.insert(Amiss::HolderGone(unit.id));
            }
        }
        amiss
    }

    fn need_a_person(&self) -> BTreeSet<UnitId> {
        let mut found: BTreeSet<UnitId> = self
            .units
            .iter()
            .filter(|unit| !matches!(unit.state, State::Done | State::Queued))
            .filter(|unit| !self.moving.contains(&unit.id))
            .map(|unit| unit.id)
            .collect();
        loop {
            let held: Vec<UnitId> = self
                .needs
                .iter()
                .filter(|need| !need.met && !found.contains(&need.unit))
                .filter(|need| match need.on.on() {
                    On::Unit(on) => found.contains(&on),
                    on => on.waits_on_the_operator(),
                })
                .map(|need| need.unit)
                .collect();
            if held.is_empty() {
                return found;
            }
            found.extend(held);
        }
    }

    fn vanished(&self, seeded: &[&str]) -> Vec<String> {
        let carried: BTreeSet<&str> = self.units.iter().filter_map(function_of).collect();
        seeded
            .iter()
            .filter(|function| !carried.contains(*function))
            .map(|function| {
                format!(
                    "{function}: the run was seeded with it, and no unit in the store carries it"
                )
            })
            .collect()
    }

    fn left_down(&self, wanted: impl Fn(u32) -> bool) -> Vec<(u32, &str)> {
        self.run
            .iter()
            .flat_map(|run| &run.left_down)
            .filter(|(seat, _)| wanted(**seat))
            .map(|(seat, down)| (*seat, down.why.as_str()))
            .collect()
    }
}

struct Judge<'s> {
    snapshot: &'s Snapshot,
    throughout: BTreeSet<Amiss>,
    need_a_person: BTreeSet<UnitId>,
}

impl Judge<'_> {
    fn moving_or_not(&self, unit: UnitId, why: String) -> Stands {
        if self.need_a_person.contains(&unit) {
            Stands::NeedsAPerson(why)
        } else {
            Stands::StillMoving(why)
        }
    }

    fn unlanded(&self, unit: &Unit, note: &str) -> Stands {
        let on_no_branch: Vec<&str> = self
            .throughout
            .iter()
            .filter_map(|amiss| match amiss {
                Amiss::OnNoBranch(id, commit) if *id == unit.id => Some(commit.as_str()),
                _ => None,
            })
            .collect();
        if !on_no_branch.is_empty() {
            return Stands::Unexplained(format!(
                "its session committed work that is on no branch: {}",
                on_no_branch.join(", ")
            ));
        }
        match unit.state {
            State::Claimed | State::Parking | State::Dropping | State::Requeueing => {
                self.claimed(unit)
            }
            State::Waiting => self.waiting(unit),
            State::Queued => self.queued(unit),
            State::ReadyToLand | State::Landing | State::Recalling => self.landing(unit),
            State::Done | State::Stuck | State::Parked | State::Dropped
                if note.trim().is_empty() =>
            {
                Stands::Unexplained(String::from("no note says why"))
            }
            State::Done | State::Stuck | State::Parked | State::Dropped => {
                Stands::NeedsAPerson(note.to_owned())
            }
        }
    }

    fn claimed(&self, unit: &Unit) -> Stands {
        let holder = unit.holder.as_deref().unwrap_or_default();
        let until = unit
            .lease_until
            .map_or_else(|| String::from("no time"), |at| at.to_string());
        if self.throughout.contains(&Amiss::HolderGone(unit.id)) {
            return Stands::Unexplained(format!(
                "held by {holder}, which has no live service, and its lease lapsed at {until}"
            ));
        }
        Stands::StillMoving(if self.snapshot.holder_is_live(holder) {
            format!("held by {holder}, which is live")
        } else {
            format!(
                "held by {holder}, which has no live service, and queued again after its lease lapses at {until}"
            )
        })
    }

    fn waiting(&self, unit: &Unit) -> Stands {
        let Some(waiting) = self.snapshot.waits.get(&unit.id) else {
            return Stands::Unexplained(String::from("nothing says what it waits on"));
        };
        if waiting.over {
            return self.takeable(unit);
        }
        let on: Vec<String> = match waiting.only_the_operator_moves() {
            Some(left) => left.iter().map(|thing| thing.for_the_operator()).collect(),
            None => waiting
                .things
                .iter()
                .filter(|thing| !thing.stands.ended())
                .map(ToString::to_string)
                .collect(),
        };
        if on.is_empty() {
            return Stands::Unexplained(String::from("it waits on nothing"));
        }
        self.moving_or_not(unit.id, format!("waits on {}", on.join(", ")))
    }

    fn queued(&self, unit: &Unit) -> Stands {
        let needs: Vec<String> = self
            .snapshot
            .needs
            .iter()
            .filter(|need| need.unit == unit.id && !need.met)
            .map(|need| need.on.to_string())
            .collect();
        if !needs.is_empty() {
            return self.moving_or_not(unit.id, format!("waits on {}", needs.join(", ")));
        }
        if self.snapshot.amiss.contains(&Amiss::Takeable(unit.id)) {
            return self.takeable(unit);
        }
        Stands::StillMoving(String::from(
            "waits until what its earlier attempt left has ended",
        ))
    }

    fn takeable(&self, unit: &Unit) -> Stands {
        let idle: Vec<String> = self
            .throughout
            .iter()
            .filter_map(|amiss| match amiss {
                Amiss::LaneIdle(lane) => Some(tracker::lane_holder(*lane)),
                _ => None,
            })
            .collect();
        if self.throughout.contains(&Amiss::Takeable(unit.id)) && !idle.is_empty() {
            return Stands::Unexplained(format!(
                "a lane can take it, and {} sat idle for {SETTLE:?}",
                idle.join(" and ")
            ));
        }
        if self.throughout.contains(&Amiss::NoLaneRuns) {
            return self.nobody_runs("lane", is_a_lane);
        }
        let mut why = String::from("waits for a lane to take it");
        for wait in &self.snapshot.paused {
            why.push_str(&format!("; {} is paused: {}", wait.holder, wait.why));
        }
        Stands::StillMoving(why)
    }

    fn landing(&self, unit: &Unit) -> Stands {
        if self.throughout.contains(&Amiss::NoLanderRuns) {
            return self.nobody_runs("lander", |seat| seat == LANDER_SEAT);
        }
        if self.need_a_person.contains(&unit.id) {
            return Stands::NeedsAPerson(String::from(
                "lands once somebody mends the default branch, which fails the checks",
            ));
        }
        Stands::StillMoving(String::from("the lander has it"))
    }

    fn nobody_runs(&self, who: &str, wanted: impl Fn(u32) -> bool) -> Stands {
        let down: Vec<&str> = self
            .snapshot
            .left_down(wanted)
            .into_iter()
            .map(|(_, why)| why)
            .collect();
        if down.is_empty() {
            Stands::Unexplained(format!("no {who} runs, and none was left down"))
        } else {
            Stands::NeedsAPerson(format!("no {who} runs: {}", down.join("; ")))
        }
    }
}

impl Watch {
    pub fn look(&mut self, world: &mut World<'_>, now: Timestamp) -> anyhow::Result<()> {
        let snapshot = world.at_one_moment(|world| world.snapshot(now))?;
        self.narrow(&snapshot);
        Ok(())
    }

    fn narrow(&mut self, snapshot: &Snapshot) -> BTreeSet<Amiss> {
        let throughout = match self.throughout.take() {
            Some(before) => &before & &snapshot.amiss,
            None => snapshot.amiss.clone(),
        };
        self.throughout = Some(throughout.clone());
        throughout
    }

    pub fn judge(mut self, world: &mut World<'_>, now: Timestamp) -> anyhow::Result<Verdict> {
        world.at_one_moment(|world| {
            let snapshot = world.snapshot(now)?;
            let judge = Judge {
                throughout: self.narrow(&snapshot),
                need_a_person: snapshot.need_a_person(),
                snapshot: &snapshot,
            };
            let mut units = Vec::new();
            for unit in &snapshot.units {
                let stands = if unit.state == State::Done {
                    landed(unit, world)?
                } else {
                    judge.unlanded(unit, &last_note(&mut world.store, unit.id)?)
                };
                units.push(Judged {
                    id: unit.id,
                    title: unit.title.clone(),
                    state: unit.state,
                    attempt: unit.attempt,
                    stands,
                });
            }
            units.sort_by(|a, b| (&a.title, a.id).cmp(&(&b.title, b.id)));
            let mut left_down = Vec::new();
            for (seat, why) in snapshot.left_down(|_| true) {
                let member = Member::in_seat(&mut world.store, seat)?;
                left_down.push(format!("{member} was left down: {why}"));
            }
            Ok(Verdict {
                units,
                vanished: snapshot.vanished(world.seeded),
                left_down,
            })
        })
    }
}

fn function_of(unit: &Unit) -> Option<&str> {
    unit.payload.get("function").and_then(Value::as_str)
}

fn landed(unit: &Unit, world: &World<'_>) -> anyhow::Result<Stands> {
    let Some(function) = function_of(unit) else {
        return Ok(Stands::Done);
    };
    Ok(if (world.on_default_branch)(function)? {
        Stands::Done
    } else if let Some(commit) = tracker::landed_commit(world.store.sql()?, unit.id)?
        && (world.removed)(&commit)
    {
        Stands::Removed(commit)
    } else {
        Stands::Unexplained(format!("{function} is not on the default branch"))
    })
}

fn last_note(store: &mut Store, unit: UnitId) -> anyhow::Result<String> {
    let (_, transitions) = Tracker::new(store).show(unit)?;
    Ok(transitions
        .into_iter()
        .rfind(|moved| !machines::unit::leaves_the_unit_where_it_is(moved.event))
        .map(|moved| moved.note)
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use std::process::{Command, ExitCode};

    use jiff::SignedDuration;
    use jobs::Request;
    use test_services::Scripted;
    use tracker::{Claim, NewUnit, Up, WAIT_STEP};

    use super::*;
    use crate::report::{Ended, Report};

    const LEASE: SignedDuration = SignedDuration::from_mins(30);

    struct Fixture {
        dir: tempfile::TempDir,
        store: Store,
        os: Scripted,
        now: Timestamp,
        run: tracker::RunId,
        seeded: Vec<&'static str>,
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let ran = Command::new("git")
            .args(["-c", "user.name=soak", "-c", "user.email=soak@localhost"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    impl Fixture {
        fn with_lanes(lanes: u32) -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            git(dir.path(), &["init", "-q", "-b", "main"]);
            git(
                dir.path(),
                &["commit", "-q", "--allow-empty", "-m", "begin"],
            );
            let mut store =
                Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
            let now = Timestamp::from_second(1_800_000_000).unwrap();
            let up = Up {
                lanes: Some(lanes),
                ..Up::default()
            };
            let run = Runs::new(&mut store).up(&up, now).unwrap().run.id;
            let mut fixture = Fixture {
                dir,
                store,
                os: Scripted::new(),
                now,
                run,
                seeded: Vec::new(),
            };
            for seat in 0..=lanes {
                let tag = MemberTag {
                    run,
                    seat,
                    start: 1,
                };
                fixture.launch(&tag.to_string());
            }
            fixture
        }

        fn launch(&mut self, tag: &str) -> jobs::JobId {
            let request = Request {
                merge_check: false,
                command: vec![String::from("member")],
                dir: self.dir.path().to_owned(),
                env: BTreeMap::new(),
                output_dir: self.dir.path().to_owned(),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                stop_timeout: Duration::from_secs(1),
                time_limit: None,
                tag: Some(tag.to_owned()),
                sandbox: None,
            };
            Jobs::new(&mut self.store, &self.os)
                .launch(&request, "test", self.now)
                .unwrap()
                .id
        }

        fn loses(&mut self, seat: u32) {
            let tag = MemberTag {
                run: self.run,
                seat,
                start: 1,
            };
            let job = Jobs::new(&mut self.store, &self.os)
                .by_tag(&tag.to_string())
                .unwrap()
                .unwrap();
            self.os.set(&job.name, Observed::Absent);
        }

        fn add(&mut self, function: &'static str) -> UnitId {
            self.seeded.push(function);
            let payload = serde_json::json!({ "function": function });
            Tracker::new(&mut self.store)
                .add_unit(
                    &NewUnit {
                        title: &format!("Write {function}"),
                        kind: "unit",
                        payload: Some(&payload),
                        ..NewUnit::default()
                    },
                    self.now,
                )
                .unwrap()
        }

        fn claim(&mut self, lane: u32) -> Claim {
            Tracker::new(&mut self.store)
                .claim(&tracker::lane_holder(lane), LEASE, self.now)
                .unwrap()
                .unwrap()
        }

        fn step(&self, claim: &Claim, kind: &str, input: &Value, result: Option<&Value>) {
            let sql = self.store.sql().unwrap();
            let seq: i64 = sql
                .query_row("SELECT count(*) FROM effect", [], |row| row.get(0))
                .unwrap();
            sql.execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, 1)",
                rusqlite::params![claim.unit.id.0, claim.attempt, seq, kind, input.to_string()],
            )
            .unwrap();
            if let Some(result) = result {
                sql.execute(
                    "UPDATE effect SET result = ?1, ended_at = 2 WHERE seq = ?2",
                    rusqlite::params![result.to_string(), seq],
                )
                .unwrap();
            }
        }

        fn judged_after(&self, between: impl FnOnce()) -> Verdict {
            let on_default_branch = |function: &str| Ok(function == "landed");
            let mut world = World {
                store: Store::open_to_read(&self.dir.path().join("state.db")).unwrap(),
                os: &self.os,
                repo: self.dir.path(),
                on_default_branch: &on_default_branch,
                removed: &|commit| commit == "rewound",
                seeded: &self.seeded,
            };
            let mut watch = Watch::default();
            watch.look(&mut world, self.now).unwrap();
            between();
            watch.judge(&mut world, self.now).unwrap()
        }

        fn stands(&self) -> Vec<Stands> {
            let verdict = self.judged_after(|| ());
            assert!(verdict.vanished.is_empty(), "{verdict:?}");
            verdict.units.into_iter().map(|unit| unit.stands).collect()
        }
    }

    fn only(stands: Vec<Stands>) -> Stands {
        let [one] = <[Stands; 1]>::try_from(stands).unwrap();
        one
    }

    fn unexplained(stands: &Stands) -> &str {
        match stands {
            Stands::Unexplained(why) => why,
            explained => panic!("no breach: {explained:?}"),
        }
    }

    #[test]
    fn a_stuck_unit_with_a_note_needs_a_person_and_one_with_none_is_unexplained() {
        for (note, needs_a_person) in [("no route to host", true), ("", false)] {
            let mut fixture = Fixture::with_lanes(2);
            fixture.add("clamp");
            let claim = fixture.claim(1);
            Tracker::new(&mut fixture.store)
                .escalate(claim.unit.id, claim.attempt, note, fixture.now)
                .unwrap();
            let stands = only(fixture.stands());
            if needs_a_person {
                assert_eq!(stands, Stands::NeedsAPerson(note.to_owned()));
            } else {
                assert_eq!(unexplained(&stands), "no note says why");
            }
        }
    }

    #[test]
    fn a_unit_waiting_on_a_job_beside_idle_lanes_is_still_moving() {
        let mut fixture = Fixture::with_lanes(2);
        fixture.add("clamp");
        let claim = fixture.claim(1);
        let job = fixture.launch("sweep");
        let on = serde_json::json!({ "on": [{ "job": job }], "wake_on_stalled": false });
        fixture.step(&claim, WAIT_STEP, &on, None);
        Tracker::new(&mut fixture.store)
            .suspend(claim.unit.id, claim.attempt, "", fixture.now)
            .unwrap();
        let stands = only(fixture.stands());
        assert!(
            matches!(&stands, Stands::StillMoving(why) if why.contains("sweep")),
            "{stands:?}"
        );
    }

    #[test]
    fn a_claim_is_unexplained_only_once_its_lease_has_lapsed_with_its_holder_gone() {
        let mut fixture = Fixture::with_lanes(2);
        fixture.add("clamp");
        fixture.claim(1);
        assert!(matches!(only(fixture.stands()), Stands::StillMoving(_)));
        fixture.now += LEASE;
        assert!(matches!(only(fixture.stands()), Stands::StillMoving(_)));
        fixture.loses(1);
        let gone = only(fixture.stands());
        assert!(
            unexplained(&gone).starts_with("held by lane-1, which has no live service"),
            "{gone:?}"
        );
        fixture.now -= SignedDuration::from_secs(1);
        assert!(matches!(only(fixture.stands()), Stands::StillMoving(_)));
    }

    #[test]
    fn a_takeable_unit_beside_two_idle_lanes_is_unexplained_and_one_that_came_late_is_not() {
        let mut fixture = Fixture::with_lanes(2);
        fixture.add("clamp");
        let mut second =
            Store::open(&fixture.dir.path().join("state.db"), uuid::Uuid::nil()).unwrap();
        let verdict = fixture.judged_after(|| {
            Tracker::new(&mut second)
                .add("Write late", "", "unit", fixture.now)
                .unwrap();
        });
        let [clamp, late] = &verdict.units[..] else {
            panic!("{verdict:?}");
        };
        assert_eq!(
            unexplained(&clamp.stands),
            "a lane can take it, and lane-1 and lane-2 sat idle for 10s"
        );
        assert!(matches!(late.stands, Stands::StillMoving(_)), "{late:?}");
    }

    #[test]
    fn a_takeable_unit_with_no_lane_needs_a_person_if_one_was_left_down_and_is_unexplained_if_not()
    {
        let mut fixture = Fixture::with_lanes(1);
        fixture.add("clamp");
        fixture.loses(1);
        assert_eq!(
            unexplained(&only(fixture.stands())),
            "no lane runs, and none was left down"
        );
        let (run, now) = (fixture.run, fixture.now);
        Runs::new(&mut fixture.store)
            .leave_down(run, 1, "died twice", || now)
            .unwrap();
        let verdict = fixture.judged_after(|| ());
        assert_eq!(verdict.left_down, ["lane-1 was left down: died twice"]);
        assert_eq!(
            verdict.units[0].stands,
            Stands::NeedsAPerson(String::from("no lane runs: died twice"))
        );
    }

    #[test]
    fn a_stuck_units_note_does_not_excuse_a_session_commit_on_no_branch() {
        let mut fixture = Fixture::with_lanes(1);
        fixture.add("clamp");
        let claim = fixture.claim(1);
        let repo = fixture.dir.path();
        git(repo, &["switch", "-q", "-c", "work"]);
        git(repo, &["commit", "-q", "--allow-empty", "-m", "the work"]);
        let commit = git(repo, &["rev-parse", "HEAD"]);
        let said = serde_json::json!({ "said": "done", "commit": commit, "report": "wrote it" });
        fixture.step(&claim, "session", &serde_json::json!({}), Some(&said));
        Tracker::new(&mut fixture.store)
            .escalate(claim.unit.id, claim.attempt, "no api", fixture.now)
            .unwrap();
        assert!(matches!(only(fixture.stands()), Stands::NeedsAPerson(_)));
        git(fixture.dir.path(), &["switch", "-q", "main"]);
        git(fixture.dir.path(), &["branch", "-q", "-D", "work"]);
        assert_eq!(
            unexplained(&only(fixture.stands())),
            format!("its session committed work that is on no branch: {commit}")
        );
    }

    #[test]
    fn a_done_unit_is_unexplained_unless_its_function_is_on_the_default_branch() {
        let mut fixture = Fixture::with_lanes(1);
        for function in ["landed", "vanished"] {
            fixture.add(function);
            let claim = fixture.claim(1);
            Tracker::new(&mut fixture.store)
                .finish(claim.unit.id, claim.attempt, "landed", fixture.now)
                .unwrap();
        }
        let stands = fixture.stands();
        assert_eq!(stands[0], Stands::Done);
        assert_eq!(
            unexplained(&stands[1]),
            "vanished is not on the default branch"
        );
    }

    #[test]
    fn only_the_done_unit_at_the_removed_commit_has_its_missing_function_explained() {
        let mut fixture = Fixture::with_lanes(1);
        for (function, commit) in [("one", "rewound"), ("two", "lost")] {
            fixture.add(function);
            let claim = fixture.claim(1);
            fixture.step(
                &claim,
                "push",
                &serde_json::json!({"commit": commit}),
                Some(&serde_json::json!({"push": "landed"})),
            );
            Tracker::new(&mut fixture.store)
                .finish(claim.unit.id, claim.attempt, "landed", fixture.now)
                .unwrap();
        }
        assert_eq!(
            fixture.stands(),
            [
                Stands::Removed(String::from("rewound")),
                Stands::Unexplained(String::from("two is not on the default branch")),
            ]
        );
    }

    #[test]
    fn a_seeded_function_no_unit_carries_is_a_breach_beside_a_done_unit_and_in_an_empty_store() {
        let missing = "clamp: the run was seeded with it, and no unit in the store carries it";
        for beside_a_done_unit in [true, false] {
            let mut fixture = Fixture::with_lanes(1);
            if beside_a_done_unit {
                fixture.add("landed");
                let claim = fixture.claim(1);
                Tracker::new(&mut fixture.store)
                    .finish(claim.unit.id, claim.attempt, "landed", fixture.now)
                    .unwrap();
            }
            fixture.seeded.push("clamp");
            let verdict = fixture.judged_after(|| ());
            assert_eq!(verdict.vanished, [missing]);
            assert!(verdict.units.iter().all(|unit| unit.stands == Stands::Done));
            assert_eq!(verdict.units.len(), usize::from(beside_a_done_unit));
            let report = Report::new(Ended::Drained, verdict, Vec::new(), Vec::new());
            assert_eq!(report.exit(), ExitCode::FAILURE);
        }
    }

    #[test]
    fn a_service_the_manager_says_nothing_of_fails_the_check_instead_of_passing_it() {
        let mut fixture = Fixture::with_lanes(1);
        fixture.add("clamp");
        fixture.os.unreachable("no answer");
        let mut world = World {
            store: Store::open_to_read(&fixture.dir.path().join("state.db")).unwrap(),
            os: &fixture.os,
            repo: fixture.dir.path(),
            on_default_branch: &|_| Ok(true),
            removed: &|_| false,
            seeded: &fixture.seeded,
        };
        let refused = Watch::default().look(&mut world, fixture.now).unwrap_err();
        assert!(refused.to_string().contains("no answer"), "{refused}");
    }
}
