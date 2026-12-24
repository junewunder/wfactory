#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use jobs::{JobId, Jobs};
use lane::{Clock, Cx, HowItRan, Mode, Outcome, Programs, Ran, Stop, Wait};
use machines::Machine;
use machines::unit::State;
use os::Observed;
use serde::{Deserialize, Serialize};
use serde_json::json;
use support::{Harness, exited};
use tracker::{NewUnit, Runs, StopTime, Tracker, UnitId, Up};

#[derive(Debug, Default, Serialize, Deserialize)]
struct Plan {
    jobs: Vec<String>,
    limit_mins: i64,
    wait: bool,
}

fn run_of(name: &str, limit_mins: i64) -> lane::Run {
    lane::Run {
        name: name.to_owned(),
        command: vec![name.to_owned()],
        time_limit: SignedDuration::from_mins(limit_mins),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn starter(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    let plan: Plan = unit.payload()?;
    let workspace = cx.workspace()?;
    let mut started = Vec::new();
    for name in &plan.jobs {
        started.push(cx.start(&workspace, run_of(name, plan.limit_mins))?);
    }
    if !plan.wait {
        return Ok(Outcome::Finished {
            note: String::from("left its jobs running"),
        });
    }
    let woke = cx.wait_on(Wait::on(started.iter().map(lane::Started::on)))?;
    let ran: Vec<Option<Ran>> = started.iter().map(|job| job.ran(&woke)).collect();
    Ok(Outcome::Finished {
        note: json!({ "ran": ran, "woke": woke }).to_string(),
    })
}

fn finisher(_: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Finished {
        note: String::from("nothing to do"),
    })
}

fn programs() -> Programs {
    Programs::new()
        .with("starter", starter)
        .with("finisher", finisher)
}

fn add(harness: &Harness, kind: &str, plan: &Plan) -> UnitId {
    let payload = serde_json::to_value(plan).unwrap();
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title: "score the build",
                kind,
                payload: Some(&payload),
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn work(harness: &Harness, mode: Mode) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    lane::work(&mut setup, &programs(), mode).unwrap()
}

fn state(harness: &Harness, id: UnitId) -> (State, u32) {
    let unit = Tracker::new(&mut harness.store()).show(id).unwrap().0;
    (unit.state, unit.attempt)
}

fn ran(harness: &Harness, id: UnitId) -> Vec<Option<Ran>> {
    let note: String = harness
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'unit' AND subject = ?1 AND event = 'finish'",
            [id.0],
            |row| row.get(0),
        )
        .unwrap();
    let note: serde_json::Value =
        serde_json::from_str(note.strip_prefix("finished: ").unwrap()).unwrap();
    serde_json::from_value(note["ran"].clone()).unwrap()
}

fn job_named(harness: &Harness, command: &str) -> jobs::Job {
    let mut store = harness.store();
    Jobs::new(&mut store, &*harness.os)
        .list(None)
        .unwrap()
        .into_iter()
        .find(|job| job.spec.command == [command])
        .unwrap()
}

fn stop_notes(harness: &Harness, job: JobId) -> Vec<(String, String)> {
    harness
        .sql()
        .prepare(
            "SELECT actor, note FROM transition WHERE machine = 'job' AND subject = ?1 AND event = 'stop'",
        )
        .unwrap()
        .query_map([job.0], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn tidy(harness: &Harness, watched: &mut lane::Watched) -> lane::Tidied {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    std::mem::swap(&mut setup.watched, watched);
    let tidied = lane::tidy(&mut setup).unwrap();
    std::mem::swap(&mut setup.watched, watched);
    tidied
}

fn stopped_before_it_settled(harness: &Harness, job: JobId, unit: UnitId) {
    let score = job;
    let order: Vec<(String, String)> = harness
        .sql()
        .prepare(
            "SELECT machine, event FROM transition
             WHERE (machine = 'job' AND subject = ?1 AND event IN ('stop', 'gone'))
                OR (machine = 'unit' AND subject = ?2 AND event = 'finish')
             ORDER BY id",
        )
        .unwrap()
        .query_map([score.0, unit.0], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        order,
        [
            (String::from("job"), String::from("stop")),
            (String::from("job"), String::from("gone")),
            (String::from("unit"), String::from("finish"))
        ],
        "the job was stopped and had ended before the unit settled"
    );
}

fn running() -> Observed {
    Observed::Running {
        pid: 7,
        memory_in_use: None,
    }
}

#[test]
fn a_unit_waiting_on_a_started_job_resumes_when_it_exits_and_is_told_how_it_ran() {
    let harness = Harness::new();
    harness.check_ends("score", vec![running(), running(), running(), exited(3)]);
    let unit = add(
        &harness,
        "starter",
        &Plan {
            jobs: vec![String::from("score")],
            limit_mins: 30,
            wait: true,
        },
    );
    work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, unit), (State::Done, 1));
    let ran = ran(&harness, unit);
    let score = ran[0].as_ref().unwrap();
    assert_eq!(score.how, HowItRan::Exited { code: 3 });
    assert_eq!(score.name, "score");
    assert_eq!(score.output, job_named(&harness, "score").spec.output);
    assert_eq!(support::starts_of(&harness, "score").len(), 1);
}

#[test]
fn a_unit_waiting_on_a_started_job_that_was_lost_is_told_so() {
    let harness = Harness::new();
    harness.check_ends("score", vec![running(), running(), Observed::Absent]);
    let unit = add(
        &harness,
        "starter",
        &Plan {
            jobs: vec![String::from("score")],
            limit_mins: 30,
            wait: true,
        },
    );
    work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, unit), (State::Done, 1));
    assert_eq!(
        ran(&harness, unit)[0].as_ref().unwrap().how,
        HowItRan::Lost {
            why: String::from("lost: vanished")
        }
    );
}

#[test]
fn a_started_job_past_its_limit_with_no_lane_watching_is_stopped_by_tidy_and_reads_as_timed_out() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.check_ends("score", vec![running()]);
    let unit = add(
        &harness,
        "starter",
        &Plan {
            jobs: vec![String::from("score")],
            limit_mins: 5,
            wait: true,
        },
    );
    work(&harness, Mode::Once);
    assert_eq!(state(&harness, unit), (State::Waiting, 1));
    let job = job_named(&harness, "score").id;
    let mut watched = lane::Watched::default();
    assert!(tidy(&harness, &mut watched).stopped.is_empty());
    harness.clock.suspend(SignedDuration::from_hours(1));
    assert!(
        tidy(&harness, &mut watched).stopped.is_empty(),
        "an hour suspended does not count once a lane has seen the job"
    );
    harness.clock.advance(SignedDuration::from_mins(6));
    assert_eq!(tidy(&harness, &mut watched).stopped, [job]);
    assert_eq!(
        stop_notes(&harness, job),
        [(
            String::from(lane::LANE_ACTOR),
            lane::past_its_limit(SignedDuration::from_mins(5))
        )]
    );
    work(&harness, Mode::Once);
    assert_eq!(state(&harness, unit), (State::Done, 1));
    assert_eq!(
        ran(&harness, unit)[0].as_ref().unwrap().how,
        HowItRan::TimedOut {
            limit: SignedDuration::from_mins(5)
        }
    );
}

#[test]
fn a_started_job_carries_its_limit_to_the_os_which_stops_it_there_and_it_reads_as_timed_out() {
    let harness = Harness::new();
    let Observed::Ended(end) = exited(143) else {
        unreachable!()
    };
    let stopped_at_its_limit = Observed::Ended(os::End {
        timed_out: true,
        ..end
    });
    harness.check_ends("score", vec![running(), stopped_at_its_limit]);
    let unit = add(
        &harness,
        "starter",
        &Plan {
            jobs: vec![String::from("score")],
            limit_mins: 5,
            wait: true,
        },
    );
    work(&harness, Mode::Once);
    assert_eq!(state(&harness, unit), (State::Waiting, 1));
    assert_eq!(
        support::starts_of(&harness, "score")[0].time_limit,
        Some(std::time::Duration::from_secs(300))
    );
    harness.clock.advance(SignedDuration::from_mins(5));
    work(&harness, Mode::Once);
    let job = job_named(&harness, "score");
    assert!(
        stop_notes(&harness, job.id).is_empty(),
        "no lane stopped it: the OS did"
    );
    assert_eq!(job.state, machines::job::State::Stopped);
    assert_eq!(state(&harness, unit), (State::Done, 1));
    assert_eq!(
        ran(&harness, unit)[0].as_ref().unwrap().how,
        HowItRan::TimedOut {
            limit: SignedDuration::from_mins(5)
        }
    );
}

#[test]
fn two_started_jobs_run_at_once_and_a_wait_on_both_wakes_when_the_first_ends_and_the_other_is_stopped_before_the_unit_settles()
 {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.check_ends("build", vec![running(), running(), exited(0)]);
    harness.check_ends("score", vec![running()]);
    let unit = add(
        &harness,
        "starter",
        &Plan {
            jobs: vec![String::from("build"), String::from("score")],
            limit_mins: 30,
            wait: true,
        },
    );
    work(&harness, Mode::Once);
    assert_eq!(state(&harness, unit), (State::Waiting, 1));
    let (build, score) = (job_named(&harness, "build"), job_named(&harness, "score"));
    assert!(!build.state.is_final() && !score.state.is_final());
    work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, unit), (State::Done, 1));
    let ran = ran(&harness, unit);
    assert_eq!(ran[0].as_ref().unwrap().how, HowItRan::Exited { code: 0 });
    assert!(ran[1].is_none(), "the score was still going: {ran:?}");
    assert_eq!(
        stop_notes(&harness, score.id),
        [(
            String::from(lane::LANE_ACTOR),
            String::from(lane::PROGRAM_ENDED)
        )]
    );
    stopped_before_it_settled(&harness, score.id, unit);
}

#[test]
fn a_job_still_running_when_its_program_ends_without_waiting_is_stopped() {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness.check_ends("score", vec![running()]);
    let unit = add(
        &harness,
        "starter",
        &Plan {
            jobs: vec![String::from("score")],
            limit_mins: 30,
            wait: false,
        },
    );
    work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, unit), (State::Done, 1));
    let score = job_named(&harness, "score");
    assert_eq!(
        stop_notes(&harness, score.id),
        [(
            String::from(lane::LANE_ACTOR),
            String::from(lane::PROGRAM_ENDED)
        )]
    );
    stopped_before_it_settled(&harness, score.id, unit);
}

#[test]
fn a_waited_on_job_survives_down_and_the_grace_running_out_and_tidy_stops_it_once_its_unit_is_parked()
 {
    let harness = Harness::new();
    harness.os.on_stop(|_| Some(Observed::Absent));
    for member in ["member lane-1", "member lander"] {
        harness.check_ends(member, vec![running()]);
    }
    harness.check_ends("score", vec![running()]);
    let unit = add(
        &harness,
        "starter",
        &Plan {
            jobs: vec![String::from("score")],
            limit_mins: 600,
            wait: true,
        },
    );
    let run = Runs::new(&mut harness.store())
        .up(
            &Up {
                lanes: Some(1),
                until: StopTime::At(harness.clock.now() + SignedDuration::from_hours(1)),
                grace: Some(SignedDuration::from_mins(20)),
                ..Up::default()
            },
            harness.clock.now(),
        )
        .unwrap()
        .run;
    {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.holder = String::from("lane-1");
        setup.settings.run = Some(run.id);
        lane::work(&mut setup, &programs(), Mode::Once).unwrap();
    }
    assert_eq!(state(&harness, unit), (State::Waiting, 1));
    let score = job_named(&harness, "score").id;
    Runs::new(&mut harness.store())
        .down(false, harness.clock.now())
        .unwrap();
    let launch = {
        let (dir, output_dir) = (harness.root.clone(), harness.state_dir.join(lane::JOBS_DIR));
        move |member: lane::Member, _: &tracker::Run| jobs::Request {
            merge_check: false,
            sandbox: None,
            command: vec![String::from("member"), member.to_string()],
            dir: dir.clone(),
            env: Default::default(),
            output_dir: output_dir.clone(),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            stop_timeout: std::time::Duration::from_secs(1),
            time_limit: None,
            tag: None,
        }
    };
    for _ in 0..4 {
        let mut store = harness.store();
        lane::Keeper::new(
            &mut store,
            &*harness.os,
            &*harness.clock,
            &launch,
            support::first_build(),
            &support::installed_first_build,
        )
        .keep(&mut || Ok(()))
        .unwrap();
        harness.clock.advance(SignedDuration::from_mins(30));
    }
    let mut watched = lane::Watched::default();
    assert!(tidy(&harness, &mut watched).stopped.is_empty());
    assert!(
        stop_notes(&harness, score).is_empty(),
        "nothing stopped the job of a unit no lane holds"
    );
    assert_eq!(
        tracker::not_counted(harness.store().sql().unwrap(), unit, 1).unwrap(),
        None,
        "the waiting unit's attempt was not called off"
    );
    Tracker::new(&mut harness.store())
        .park(unit, "the owner looks at it", harness.clock.now())
        .unwrap();
    assert_eq!(tidy(&harness, &mut watched).stopped, [score]);
}
