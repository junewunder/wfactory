use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Cx, IssueHold, IssueQueue, Issues, Mode, Outcome, Stop, VirtualClock};
use machines::unit::Event;
use os::{JobName, Observed};
use serde_json::{Value, json};
use store::Store;
use test_github::{FakeGh, Place};
use test_services::{MadeOnce, Scripted};
use tracker::{
    Acting, ClaimHours, HandOff, NewQueueCap, NewUnit, On, Only, Run, RunId, Runs, StopTime,
    Tracker, Unit, UnitId, Up, WaitInput,
};

use super::Factory;
use super::why::Asking;
use crate::commands::{DATABASE_FILE, open_store};
use crate::hand::Hand;
use crate::output::{Output, Render};
use crate::status::{HeldSeen, Listed, QueueSeen};
use crate::unit_name::UnitName;
use crate::why::Reason::{self, *};
use crate::why::{Held, Lasts, Why};

const TTL: SignedDuration = SignedDuration::from_mins(5);
const MINUTE: SignedDuration = SignedDuration::from_mins(1);
const REPO: &str = "o/r";
const READY: &str = "ready";

const QUEUE: IssueQueue = IssueQueue {
    repository: |_| Ok(String::from(REPO)),
    label: READY,
    kind: "issue",
    prerequisites: Some(|body| {
        let after = body.strip_prefix("after #");
        after.and_then(|n| n.parse().ok()).into_iter().collect()
    }),
    holds: Some(|listed| {
        let kept = listed.open.iter().filter(|i| i.title.contains("later"));
        Ok(kept
            .map(|issue| {
                (
                    issue.number,
                    IssueHold::from(String::from("it is kept for later")),
                )
            })
            .collect::<BTreeMap<_, _>>())
    }),
};

fn start() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn minutes(n: i64) -> Timestamp {
    start() + SignedDuration::from_mins(n)
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

fn finishes(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::finished("nothing to land"))
}

impl Factory {
    pub(crate) fn why_from_the_store_alone(
        &self,
        which: &UnitName,
        state_dir: &Path,
        now: Timestamp,
    ) -> anyhow::Result<Why> {
        let asking = Asking {
            os: &Scripted::new(),
            clock: &VirtualClock::new(now),
            state_dir,
            root: Some(state_dir),
            usage_file: None,
            seen: &QueueSeen::default(),
            not_read: &[],
        };
        self.why(&mut open_store(state_dir, now)?, which, &asking)
    }
}

struct World {
    dir: tempfile::TempDir,
    gh: FakeGh,
    clock: Arc<VirtualClock>,
    os: Scripted,
    factory: Factory,
}

impl World {
    fn of(factory: impl FnOnce(Factory) -> Factory) -> World {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path();
        std::fs::create_dir(at.join("state")).unwrap();
        static CLONED: MadeOnce = MadeOnce::new();
        CLONED
            .put_in(at, |at| {
                git(at, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
                git(at, &["clone", "-q", "origin.git", "repo"]);
                let repo = at.join("repo");
                git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
                git(&repo, &["push", "-q", "origin", "HEAD:main"]);
            })
            .unwrap();
        let clock = Arc::new(VirtualClock::new(start()));
        let fake = FakeGh::new(Place {
            dir: at.to_owned(),
            origin: at.join("origin.git"),
            clock: clock.clone(),
        });
        fake.holds_issues();
        let mut gh = fake.gh();
        gh.backoff.file = Some(at.join("github.json"));
        let plain = Factory::new("f")
            .gh(gh)
            .program("unit", finishes)
            .program("issue", finishes)
            .expects("unit", SignedDuration::from_mins(30));
        World {
            factory: factory(plain),
            gh: fake,
            clock,
            os: Scripted::new(),
            dir,
        }
    }

    fn with_a_queue() -> World {
        World::of(|factory| factory)
    }

    fn with_issues() -> World {
        World::of(|factory| factory.issue_lane("issues", QUEUE))
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn usage(&self) -> PathBuf {
        self.dir.path().join("usage.json")
    }

    fn store(&self) -> Store {
        open_store(&self.state(), start()).unwrap()
    }

    fn sql(&self, sql: &str) {
        let writes = rusqlite::Connection::open(self.state().join(DATABASE_FILE)).unwrap();
        writes.execute_batch(sql).unwrap();
    }

    fn up(&self, up: Up) -> Run {
        let up = Up {
            lanes: up.lanes.or(Some(1)),
            ..up
        };
        Runs::new(&mut self.store()).up(&up, start()).unwrap().run
    }

    fn unit(&self, title: &str, labels: &[&str]) -> UnitId {
        let labels: Vec<String> = labels.iter().map(|label| (*label).to_owned()).collect();
        Tracker::new(&mut self.store())
            .add_unit(
                &NewUnit {
                    title,
                    kind: "unit",
                    labels: &labels,
                    ..NewUnit::default()
                },
                start(),
            )
            .unwrap()
    }

    fn claimed(&self, title: &str) -> UnitId {
        let id = self.unit(title, &[]);
        let claim = Tracker::new(&mut self.store())
            .claim("lane-9", TTL, start())
            .unwrap()
            .unwrap();
        assert_eq!(claim.unit.id, id);
        id
    }

    fn handed_off(&self, title: &str) -> UnitId {
        let id = self.claimed(title);
        let hand_off = HandOff {
            commit: String::from("c1"),
            base: String::from("t0"),
            checked: json!({}),
            checks: json!([]),
            scope: None,
        };
        Tracker::new(&mut self.store())
            .hand_off(id, 1, &hand_off, start())
            .unwrap();
        id
    }

    fn runs_a_job(&self, of: UnitId) {
        let spec = json!({
            "command": ["suite"], "dir": "/", "output": "/unread", "memory_max": null,
            "stop_timeout": "PT1S", "env_names": []
        });
        self.sql(&format!(
            "INSERT INTO job (id, name, tag, state, spec, launched_at)
             VALUES (7, 'suite', 't{of}.a1.s3', 'running', '{spec}', {})",
            start().as_millisecond()
        ));
        let running = Observed::Running {
            pid: 7,
            memory_in_use: None,
        };
        self.os.set(&JobName::new("suite").unwrap(), running);
    }

    fn need(&self, id: UnitId, on: &On) {
        Tracker::new(&mut self.store())
            .need(id, on, start())
            .unwrap();
    }

    fn waits(&self, title: &str, on: On) -> UnitId {
        let id = self.claimed(title);
        let mut store = self.store();
        let on = tracker::resolve_wait(store.sql().unwrap(), &[on]).unwrap();
        let input = serde_json::to_string(&WaitInput {
            on,
            wake_on_stalled: false,
            give_up_after: None,
        })
        .unwrap();
        self.sql(&format!(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES ({id}, 1, 0, 'wait', '{input}', {})",
            start().as_millisecond()
        ));
        Tracker::new(&mut store)
            .suspend(id, 1, "waits", start())
            .unwrap();
        id
    }

    fn waits_no_longer(&self, title: &str) -> UnitId {
        let ended = self.unit("press", &[]);
        Tracker::new(&mut self.store())
            .park(ended, "", start())
            .unwrap();
        let id = self.waits(title, On::Unit(ended));
        Tracker::new(&mut self.store())
            .drop_unit(ended, "", start())
            .unwrap();
        id
    }

    fn issue(&self, title: &str, body: &str, labels: &[&str]) -> String {
        let number = self.gh.issue_opened(title, body, labels);
        format!("{REPO}#{number}")
    }

    fn looks_for_needs(&self) {
        let (mut store, state) = (self.store(), self.state());
        let now = || self.clock.now();
        let mut hand = Hand {
            store: &mut store,
            state_dir: &state,
            clock: &now,
            root: Some(self.repo()),
            gh: self.factory.gh.clone(),
            scopes: None,
            owner_checks: Vec::new(),
            checks_by_eye: Vec::new(),
            deciding_files: None,
            issue_queues: Vec::new(),
            starts: Default::default(),
            default_branch: self.factory.default_branch(),
            memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
            slot_limits: Default::default(),
            runs_checks_with: None,
            offers: crate::mcp::ToolsOffered::default(),
            answer_by: None,
            guards: Vec::new(),
            owner_jobs: Vec::new(),
            default_worker: None,
            stack_gates: Vec::new(),
            out: Output::of(false),
        };
        hand.issue_needs(QUEUE).unwrap();
    }

    fn a_person_opens_a_pull_request_for(&self, issue: &str) {
        let repo = self.repo();
        git(&repo, &["branch", "by-hand", "origin/main"]);
        git(&repo, &["push", "-q", "origin", "by-hand"]);
        let body = format!("Closes {issue}");
        self.gh.run(&[
            "pr", "create", "--head", "by-hand", "--base", "main", "--title", "t", "--body", &body,
        ]);
    }

    fn seen(&self) -> QueueSeen {
        let mut seen = QueueSeen {
            issue_kinds: self.factory.issue_kinds(),
            ..QueueSeen::default()
        };
        if self.factory.issue_queues().is_empty() {
            return seen;
        }
        let repo = self.repo();
        let issues = Issues::new(&self.factory.gh, &repo, REPO);
        seen.listed.push(Listed {
            repo: String::from(REPO),
            label: String::from(READY),
            kind: String::from("issue"),
            approved_by_others: None,
            listing: QUEUE.listed_to_show(&issues, SignedDuration::ZERO).unwrap(),
        });
        seen.held = crate::status::held_in_log(&self.state(), self.clock.now()).unwrap();
        for number in self.gh.pull_requests() {
            let body = self.gh.pr_file(number, "body");
            let (_, issue) = body.trim().rsplit_once('#').unwrap();
            seen.held.push(HeldSeen {
                key: lane::issue_key(REPO, issue.parse().unwrap()),
                pull_request: Some(number),
                url: None,
                head: Some(self.gh.branch_of(number)),
                permission_unknown: None,
                why: None,
                by: String::from("lane-1"),
                at: start(),
            });
        }
        seen
    }

    fn asking<'a>(&'a self, state: &'a Path, repo: &'a Path, seen: &'a QueueSeen) -> Asking<'a> {
        Asking {
            os: &self.os,
            clock: &*self.clock,
            state_dir: state,
            root: Some(repo),
            usage_file: Some(self.usage()),
            seen,
            not_read: &[],
        }
    }

    fn why_seeing(&self, which: &str, seen: &QueueSeen) -> anyhow::Result<Why> {
        let (state, repo) = (self.state(), self.repo());
        let which: UnitName = which.parse().map_err(anyhow::Error::msg)?;
        let asking = self.asking(&state, &repo, seen);
        self.factory.why(&mut self.store(), &which, &asking)
    }

    fn why(&self, which: &str) -> Why {
        self.why_seeing(which, &self.seen()).unwrap()
    }

    fn a_lane_works(&self, run: &Run, lane: u32, mode: Mode) -> Vec<lane::Settled> {
        let (state, repo) = (self.state(), self.repo());
        let seen = QueueSeen::default();
        let asking = self.asking(&state, &repo, &seen);
        let mut store = self.store();
        let holder = format!("lane-{lane}");
        let mut setup = self.factory.setup_to_ask(&mut store, &asking, &holder);
        setup.settings.run = Some(run.id);
        setup.settings.labels = run.labels_of(lane);
        setup.kind = Some(self.factory.kind_named(run.kind_of(lane)).unwrap());
        lane::work(&mut setup, &self.factory.programs, mode).unwrap()
    }

    fn lanes_claim_at_once(&self, which: &str) -> bool {
        let Some(run) = Runs::new(&mut self.store()).open_run().unwrap() else {
            return false;
        };
        let before = self.moves_of(which).len();
        for lane in run.wanted_lanes() {
            if run.left_down.contains_key(&lane) {
                continue;
            }
            loop {
                let settled = self.a_lane_works(&run, lane, Mode::WithoutWaiting);
                if settled.is_empty() || self.clock.now() >= minutes(1) {
                    break;
                }
            }
        }
        self.moves_of(which)[before..].iter().any(|(event, at)| {
            matches!(event, Event::Claim | Event::Resume) && at.duration_since(start()) < MINUTE
        })
    }

    fn moves_of(&self, which: &str) -> Vec<(Event, Timestamp)> {
        let mut store = self.store();
        let tracker = Tracker::new(&mut store);
        let id = match which.strip_prefix("o/r#") {
            Some(number) => {
                let key = lane::issue_key(REPO, number.parse().unwrap());
                let units = tracker.list(None).unwrap();
                let of_it = units.iter().rev().find(|u| u.key.as_deref() == Some(&*key));
                match of_it {
                    Some(unit) => unit.id,
                    None => return Vec::new(),
                }
            }
            None => UnitId(which.parse().unwrap()),
        };
        let (_, moves) = tracker.show(id).unwrap();
        moves.iter().map(|moved| (moved.event, moved.at)).collect()
    }
}

struct Case {
    name: &'static str,
    given: fn(&World) -> String,
    held_by: &'static [(Reason, &'static str)],
}

fn told(why: &Why) -> Vec<Reason> {
    why.held_by.iter().map(|held| held.reason).collect()
}

fn answers_as_the_lanes_do(world: fn() -> World, cases: &[Case]) {
    let mut free = 0;
    for Case {
        name,
        given,
        held_by,
    } in cases
    {
        let world = world();
        let which = given(&world);
        let why = world.why(&which);
        let expected: Vec<Reason> = held_by.iter().map(|(reason, _)| *reason).collect();
        assert_eq!(told(&why), expected, "{name}: {why:#?}");
        for (held, (_, ends)) in why.held_by.iter().zip(*held_by) {
            assert!(held.ends_when.contains(ends), "{name}: {held:#?}");
        }
        let nothing_holds_it = why.held_by.is_empty();
        assert_eq!(
            world.lanes_claim_at_once(&which),
            nothing_holds_it,
            "{name}: a lane and `why` disagree: {why:#?}"
        );
        free += u32::from(nothing_holds_it);
    }
    assert!(free > 0, "no case in which a lane claims");
}

fn acting() -> Acting {
    Acting::new("overseer-1", "the disk is changed").unwrap()
}

fn cap_of_one() -> Up {
    Up {
        queue_cap: NewQueueCap::Runs(NonZeroU32::MIN),
        ..Up::default()
    }
}

fn only(label: &str) -> Up {
    Up {
        only: Only::Labels(vec![label.to_owned()]),
        ..Up::default()
    }
}

fn holds_by_hand(world: &World, run: RunId) {
    lane::hold_by_hand(&world.state(), run, &acting(), Some(minutes(90)), start()).unwrap();
}

fn hits_the_limit(world: &World) {
    lane::take_limit_hit(&world.usage(), "the limit is hit", start(), start()).unwrap();
}

fn refused(world: &World, file: &str) {
    let refused = json!({
        "state": "backing_off",
        "last": {"at": start(), "until": minutes(10), "refusals": 1, "why": "no answer"}
    });
    std::fs::write(world.dir.path().join(file), refused.to_string()).unwrap();
}

#[test]
fn a_unit_is_held_for_every_reason_that_would_stop_a_lane_and_for_no_other() {
    answers_as_the_lanes_do(
        World::with_a_queue,
        &[
            Case {
                name: "nothing holds it",
                given: |world| {
                    world.up(Up::default());
                    world.unit("fold", &[]).to_string()
                },
                held_by: &[],
            },
            Case {
                name: "two are ahead of it",
                given: |world| {
                    world.up(Up::default());
                    world.unit("first", &[]);
                    world.unit("second", &[]);
                    world.unit("third", &[]).to_string()
                },
                held_by: &[],
            },
            Case {
                name: "the lanes take its label",
                given: |world| {
                    world.up(only("maps"));
                    world.unit("fold", &["maps"]).to_string()
                },
                held_by: &[],
            },
            Case {
                name: "done",
                given: |world| {
                    let id = world.claimed("fold");
                    world.up(Up::default());
                    Tracker::new(&mut world.store())
                        .finish(id, 1, "folded", start())
                        .unwrap();
                    id.to_string()
                },
                held_by: &[(Done, "new unit")],
            },
            Case {
                name: "dropped",
                given: |world| {
                    world.up(Up::default());
                    let id = world.unit("fold", &[]);
                    Tracker::new(&mut world.store())
                        .drop_unit(id, "not wanted", start())
                        .unwrap();
                    id.to_string()
                },
                held_by: &[(Dropped, "adds it again")],
            },
            Case {
                name: "claimed",
                given: |world| {
                    world.up(Up::default());
                    world.claimed("fold").to_string()
                },
                held_by: &[(Taken, "the attempt ends")],
            },
            Case {
                name: "with the lander",
                given: |world| {
                    world.up(Up::default());
                    world.handed_off("fold").to_string()
                },
                held_by: &[(Taken, "it lands")],
            },
            Case {
                name: "stuck",
                given: |world| {
                    world.up(Up::default());
                    let id = world.claimed("fold");
                    Tracker::new(&mut world.store())
                        .escalate(id, 1, "it tears", start())
                        .unwrap();
                    id.to_string()
                },
                held_by: &[(Stuck, "`tracker requeue 1`")],
            },
            Case {
                name: "set aside",
                given: |world| {
                    world.up(Up::default());
                    let id = world.unit("fold", &[]);
                    Tracker::new(&mut world.store())
                        .park(id, "not now", start())
                        .unwrap();
                    id.to_string()
                },
                held_by: &[(Parked, "`tracker unpark 1`")],
            },
            Case {
                name: "waits in its attempt",
                given: |world| {
                    world.up(Up::default());
                    let id = world.waits("fold", On::Time(minutes(30)));
                    id.to_string()
                },
                held_by: &[(Waiting, "ends")],
            },
            Case {
                name: "its wait is over",
                given: |world| {
                    world.up(Up::default());
                    world.waits_no_longer("fold").to_string()
                },
                held_by: &[],
            },
            Case {
                name: "its wait is over and the lanes are down",
                given: |world| {
                    let run = world.up(Up::default());
                    Runs::new(&mut world.store())
                        .leave_down_until_up(run.id, 1, "its build is gone", start)
                        .unwrap();
                    world.waits_no_longer("fold").to_string()
                },
                held_by: &[(LanesDown, "`up` starts the lanes again")],
            },
            Case {
                name: "its wait is over and one of two lanes is down",
                given: |world| {
                    let run = world.up(Up {
                        lanes: Some(2),
                        ..Up::default()
                    });
                    Runs::new(&mut world.store())
                        .leave_down_until_up(run.id, 1, "its build is gone", start)
                        .unwrap();
                    world.waits_no_longer("fold").to_string()
                },
                held_by: &[],
            },
            Case {
                name: "needs a unit",
                given: |world| {
                    world.up(Up::default());
                    let first = world.claimed("press");
                    let id = world.unit("fold", &[]);
                    world.need(id, &On::Unit(first));
                    id.to_string()
                },
                held_by: &[(Prerequisite, "unit 1 is done")],
            },
            Case {
                name: "needs a time",
                given: |world| {
                    world.up(Up::default());
                    let id = world.unit("fold", &[]);
                    world.need(id, &On::Time(minutes(30)));
                    id.to_string()
                },
                held_by: &[(Prerequisite, "it is 2027-")],
            },
            Case {
                name: "its earlier draft is being closed",
                given: |world| {
                    world.up(Up::default());
                    let id = world.unit("fold", &[]);
                    let claim = "c".repeat(40);
                    world.sql(&format!(
                        "PRAGMA foreign_keys = OFF;
                         INSERT INTO draft_close (unit, claim, pull_request, url, note, retry_after)
                         VALUES ({id}, '{claim}', 7, 'https://github.test/o/r/pull/7', '', {})",
                        minutes(60).as_millisecond()
                    ));
                    id.to_string()
                },
                held_by: &[(ClosingDraft, "GitHub has closed that draft")],
            },
            Case {
                name: "its last attempt left a job running",
                given: |world| {
                    world.up(Up::default());
                    let id = world.claimed("fold");
                    Tracker::new(&mut world.store())
                        .release(id, 1, "stopped", start())
                        .unwrap();
                    world.runs_a_job(id);
                    id.to_string()
                },
                held_by: &[(LeftRunning, "`job stop 7`")],
            },
            Case {
                name: "a person asked for it in a session",
                given: |world| {
                    world.up(Up::default());
                    let filed = tracker::FiledAs {
                        key: String::from("wish-1"),
                        shown: String::from("wish 1"),
                    };
                    let mut store = world.store();
                    let mut tracker = Tracker::new(&mut store);
                    tracker
                        .begin_to_file_a_wish("asked-here", "digest", start())
                        .unwrap();
                    tracker
                        .wish_is_filed("asked-here", "digest", &filed, start())
                        .unwrap();
                    let listed = [tracker::Outside::new(filed.key.as_str(), "fold", "issue")];
                    let claim = tracker
                        .claim_outside("asked-here", TTL, start(), &listed)
                        .unwrap()
                        .unwrap();
                    tracker
                        .let_go(claim.unit.id, claim.attempt, "handed back", start())
                        .unwrap();
                    claim.unit.id.to_string()
                },
                held_by: &[(KeptForItsSession, "that session takes it again")],
            },
            Case {
                name: "no run",
                given: |world| world.unit("fold", &[]).to_string(),
                held_by: &[(NoRun, "`up` starts a run")],
            },
            Case {
                name: "the lanes take another label",
                given: |world| {
                    world.up(only("maps"));
                    world.unit("fold", &["cards"]).to_string()
                },
                held_by: &[(OtherLabels, "`up --only`")],
            },
            Case {
                name: "the run stops claiming",
                given: |world| {
                    let run = world.up(Up {
                        until: StopTime::At(minutes(1)),
                        ..Up::default()
                    });
                    world.sql(&format!(
                        "UPDATE run SET until = {} WHERE id = {}",
                        start().as_millisecond(),
                        run.id.0
                    ));
                    world.unit("fold", &[]).to_string()
                },
                held_by: &[(StopTime, "a later stop time")],
            },
            Case {
                name: "it would not finish in time",
                given: |world| {
                    world.up(Up {
                        until: StopTime::At(minutes(2)),
                        ..Up::default()
                    });
                    world.unit("fold", &[]).to_string()
                },
                held_by: &[(WontFit, "`up --until`")],
            },
            Case {
                name: "the lanes are down",
                given: |world| {
                    let run = world.up(Up::default());
                    Runs::new(&mut world.store())
                        .leave_down_until_up(run.id, 1, "its build is gone", start)
                        .unwrap();
                    world.unit("fold", &[]).to_string()
                },
                held_by: &[(LanesDown, "`up` starts the lanes again")],
            },
            Case {
                name: "held by hand",
                given: |world| {
                    let run = world.up(Up::default());
                    holds_by_hand(world, run.id);
                    world.unit("fold", &[]).to_string()
                },
                held_by: &[(HeldByHand, "`go-on`")],
            },
            Case {
                name: "outside its hours",
                given: |world| {
                    let zone = world.clock.zone();
                    let from = minutes(120).to_zoned_datetime(zone.clone());
                    let to = minutes(240).to_zoned_datetime(zone);
                    let hours = format!("{}-{}", from.strftime("%H:%M"), to.strftime("%H:%M"));
                    world.up(Up {
                        hours: ClaimHours::Within(hours.parse().unwrap()),
                        ..Up::default()
                    });
                    world.unit("fold", &[]).to_string()
                },
                held_by: &[(OutsideHours, "`up --hours none`")],
            },
            Case {
                name: "the run finishes",
                given: |world| {
                    world.up(Up::default());
                    world.claimed("keeps the run open");
                    let id = world.unit("fold", &[]);
                    Runs::new(&mut world.store()).finish(None, start()).unwrap();
                    id.to_string()
                },
                held_by: &[(Finishing, "`up` lets the run go on")],
            },
            Case {
                name: "the run moves to another build",
                given: |world| {
                    let run = world.up(Up::default());
                    let mut store = world.store();
                    let mut runs = Runs::new(&mut store);
                    let here = os::Build::running().unwrap();
                    runs.move_to_build(&run, &here, start).unwrap();
                    runs.onto(tracker::Onto {
                        build: os::Build::of(b"another"),
                        replayed: None,
                    })
                    .up(&Up::default(), start())
                    .unwrap();
                    world.unit("fold", &[]).to_string()
                },
                held_by: &[(RunMoves, "runs that build")],
            },
            Case {
                name: "the landing queue is full",
                given: |world| {
                    world.up(cap_of_one());
                    world.handed_off("press");
                    world.unit("fold", &[]).to_string()
                },
                held_by: &[(LandingQueueFull, "`up --queue-cap`")],
            },
            Case {
                name: "the usage limit is hit",
                given: |world| {
                    world.up(Up::default());
                    hits_the_limit(world);
                    world.unit("fold", &[]).to_string()
                },
                held_by: &[(UsagePause, "it is 2027-")],
            },
            Case {
                name: "GitHub cannot be reached",
                given: |world| {
                    world.up(Up::default());
                    refused(world, lane::OUTAGE_FILE);
                    world.unit("fold", &[]).to_string()
                },
                held_by: &[(GithubOutage, "GitHub answers")],
            },
            Case {
                name: "a full queue, a time and other labels at once",
                given: |world| {
                    world.handed_off("press");
                    world.up(Up {
                        only: Only::Labels(vec![String::from("maps")]),
                        ..cap_of_one()
                    });
                    let id = world.unit("fold", &["cards"]);
                    world.need(id, &On::Time(minutes(1)));
                    id.to_string()
                },
                held_by: &[
                    (OtherLabels, "`up --only`"),
                    (LandingQueueFull, "`up --queue-cap`"),
                    (Prerequisite, "it is 2027-"),
                ],
            },
        ],
    );
}

#[test]
fn an_issue_is_held_for_every_reason_that_would_stop_a_lane_and_for_no_other() {
    answers_as_the_lanes_do(
        World::with_issues,
        &[
            Case {
                name: "nothing holds it, and one is ahead",
                given: |world| {
                    world.up(Up::default());
                    world.issue("Press", "", &[READY]);
                    world.issue("Fold", "", &[READY])
                },
                held_by: &[],
            },
            Case {
                name: "its label is missing",
                given: |world| {
                    world.up(Up::default());
                    world.issue("Fold", "", &["cards"])
                },
                held_by: &[(NotListed, "--add-label ready")],
            },
            Case {
                name: "it is closed",
                given: |world| {
                    world.up(Up::default());
                    let issue = world.issue("Fold", "", &[READY]);
                    let number = issue.rsplit_once('#').unwrap().1;
                    world.gh.run(&["issue", "close", number]);
                    issue
                },
                held_by: &[(NotListed, "it is open with the label")],
            },
            Case {
                name: "GitHub has no such issue",
                given: |world| {
                    world.up(Up::default());
                    world.issue("Fold", "", &[READY]);
                    String::from("o/r#999")
                },
                held_by: &[(NotListed, "it is open with the label")],
            },
            Case {
                name: "another issue without the label blocks it",
                given: |world| {
                    world.up(Up::default());
                    let first = world.issue("Press", "", &[]);
                    let (_, number) = first.rsplit_once('#').unwrap();
                    let issue = world.issue("Fold", &format!("after #{number}"), &[READY]);
                    world.looks_for_needs();
                    issue
                },
                held_by: &[(Prerequisite, "that issue is closed as completed")],
            },
            Case {
                name: "the factory holds it",
                given: |world| {
                    world.up(Up::default());
                    let issue = world.issue("Fold it later", "", &[READY]);
                    world.looks_for_needs();
                    issue
                },
                held_by: &[(FactoryHold, "the factory lets it go")],
            },
            Case {
                name: "the factory holds it and an issue blocks it",
                given: |world| {
                    world.up(Up::default());
                    let first = world.issue("Press", "", &[]);
                    let (_, number) = first.rsplit_once('#').unwrap();
                    let issue = world.issue("Fold it later", &format!("after #{number}"), &[READY]);
                    world.looks_for_needs();
                    issue
                },
                held_by: &[
                    (FactoryHold, "the factory lets it go"),
                    (Prerequisite, "that issue is closed as completed"),
                ],
            },
            Case {
                name: "another machine has a pull request for it",
                given: |world| {
                    world.up(Up::default());
                    let issue = world.issue("Fold", "", &[READY]);
                    world.a_person_opens_a_pull_request_for(&issue);
                    issue
                },
                held_by: &[(HeldElsewhere, "is merged or closed")],
            },
            Case {
                name: "the lanes take another label",
                given: |world| {
                    world.up(only("maps"));
                    world.issue("Fold", "", &[READY])
                },
                held_by: &[(OtherLabels, "`up --only`")],
            },
            Case {
                name: "held by hand",
                given: |world| {
                    let run = world.up(Up::default());
                    holds_by_hand(world, run.id);
                    world.issue("Fold", "", &[READY])
                },
                held_by: &[(HeldByHand, "`go-on`")],
            },
            Case {
                name: "the landing queue is full",
                given: |world| {
                    world.handed_off("press");
                    world.up(cap_of_one());
                    world.issue("Fold", "", &[READY])
                },
                held_by: &[(LandingQueueFull, "`up --queue-cap`")],
            },
        ],
    );
}

fn holds_it(world: &World, which: &str, seen: &QueueSeen) -> Vec<Reason> {
    told(&world.why_seeing(which, seen).unwrap())
}

#[test]
fn why_names_the_run_filter_for_an_issue_approved_by_someone_else() {
    let world = World::with_issues();
    world.up(Up {
        mine: Some(true),
        ..Up::default()
    });
    let issue = world.issue("Fold", "", &[READY]);
    let mut seen = world.seen();
    let listed = &mut seen.listed[0];
    listed.approved_by_others = Some([listed.listing.issues[0].number].into());
    assert_eq!(holds_it(&world, &issue, &seen), [ApprovedByOthers]);
    seen.listed[0].listing.issues.clear();
    seen.listed[0].listing.complete = false;
    seen.listed[0].approved_by_others = Some(Default::default());
    assert_eq!(holds_it(&world, &issue, &seen), [ListingNotRead]);
}

#[test]
fn why_explains_a_hold_when_the_lane_could_not_read_the_authors_permission() {
    let world = World::with_issues();
    let run = world.up(Up::default());
    let issue = world.issue("Fold", "", &[READY]);
    let mut seen = world.seen();
    let body = format!("Closes {issue}");
    let number = test_github::fork_opens_from(&world.gh.state, "work", &body, "[]");
    std::fs::write(world.gh.pr(number).join("author"), "reader").unwrap();
    world.gh.viewer_has("READ");
    let log = crate::logging::log_path(&world.state());
    let (layer, guard) =
        logdb::open(&log, String::from("lane"), |error| panic!("{error}")).unwrap();
    test_log::captured_by(layer, || world.a_lane_works(&run, 1, Mode::Once));
    drop(guard);

    seen.held = crate::status::held_in_log(&world.state(), Timestamp::UNIX_EPOCH).unwrap();
    let why = world.why_seeing(&issue, &seen).unwrap();
    assert_eq!(told(&why), [HeldElsewhere], "{why:#?}");
    let held = &why.held_by[0];
    assert!(
        held.why.contains(&format!("pull request #{number}")),
        "{held:?}"
    );
    assert!(
        held.why.contains("permission to write is unknown"),
        "{held:?}"
    );
    assert!(
        held.why.contains("wf cannot tell what reader may do"),
        "{held:?}"
    );
    assert!(held.ends_when.contains("cannot push"), "{held:?}");
}

#[test]
fn an_issue_is_held_while_github_limits_calls_and_until_an_up_has_moved_the_run() {
    let world = World::with_issues();
    let run = world.up(Up::default());
    let issue = world.issue("Fold", "", &[READY]);
    let seen = world.seen();
    assert_eq!(holds_it(&world, &issue, &seen), []);
    let state = world.state();
    let hold = lane::ClaimHold::begin(&state, "a new build", minutes(5), &*world.clock).unwrap();
    refused(&world, "github.json");
    let why = world.why_seeing(&issue, &seen).unwrap();
    assert_eq!(told(&why), [GithubLimit, HeldByUp], "{why:#?}");
    assert!(!world.lanes_claim_at_once(&issue));
    drop(hold);
    assert_eq!(holds_it(&world, &issue, &seen), [GithubLimit]);
    std::fs::remove_file(world.dir.path().join("github.json")).unwrap();
    assert_eq!(holds_it(&world, &issue, &seen), []);
    lane::hold_by_hand(&state, run.id, &Acting::default(), None, start()).unwrap();
    let why = world.why_seeing(&issue, &seen).unwrap();
    assert_eq!(told(&why), [HeldByHand]);
    assert!(
        why.human().contains("the operator holds new claims"),
        "{why:#?}"
    );
}

#[test]
fn an_issue_listed_as_closed_or_without_the_label_is_told_so_and_one_past_the_listing_too() {
    let world = World::with_issues();
    world.up(Up::default());
    let closed = world.issue("Press", "", &[READY]);
    let unlabelled = world.issue("Fold", "", &[READY]);
    let past = world.issue("Pack", "", &[READY]);
    let mut seen = world.seen();
    let listing = &mut seen.listed[0].listing;
    listing.issues.truncate(2);
    listing.issues[0].state = String::from("CLOSED");
    listing.issues[1].labels.clear();
    listing.complete = false;
    for (issue, reason, ends) in [
        (&closed, Closed, "reopens it with the label ready"),
        (&unlabelled, Unlabelled, "--add-label ready"),
        (&past, PastTheListing, "`tracker prioritize`"),
    ] {
        let why = world.why_seeing(issue, &seen).unwrap();
        assert_eq!(told(&why), [reason], "{why:#?}");
        assert!(why.held_by[0].ends_when.contains(ends), "{why:#?}");
        assert_eq!(why.ahead, None);
    }
    seen.listed.clear();
    seen.unknown.push(String::from("GitHub did not answer"));
    let why = world.why_seeing(&closed, &seen).unwrap();
    assert_eq!(told(&why), [ListingNotRead], "{why:#?}");
    assert_eq!(why.notes, ["GitHub did not answer"]);
}

#[test]
fn a_review_needed_before_the_factory_merges_lasts_until_someone_acts() {
    let world = World::with_a_queue();
    world.up(Up::default());
    let id = world.waits(
        "fold",
        On::Probe {
            name: String::from("pr"),
            arg: String::from("7@abc"),
        },
    );
    let probe = tracker::Probe::new("pr", MINUTE, |_| {
        Ok(tracker::Probing::WaitsFor {
            action: tracker::RequestedAction::Review,
            why: String::from("review required"),
            people: vec![String::from("reviewer")],
            you: false,
        })
    });
    tracker::Probes::new(&mut world.store())
        .run_due(&[probe], &start)
        .unwrap();
    let why = world.why(&id.to_string());
    assert_eq!(told(&why), [Waiting]);
    let held = &why.held_by[0];
    assert_eq!(
        *held,
        Held::new(Waiting, Lasts::UntilSomeoneActs, &held.why, &held.ends_when)
    );
}

#[test]
fn a_waiting_unit_whose_lanes_are_down_is_told_when_one_is_tried_again() {
    for (until, tried_at) in [
        (StopTime::Clear, Some(start() + tracker::FIRST_PAUSE)),
        (StopTime::At(minutes(1)), None),
    ] {
        let world = World::with_a_queue();
        let run = world.up(Up {
            until,
            ..Up::default()
        });
        Runs::new(&mut world.store())
            .leave_down(run.id, 1, "it died twice", start)
            .unwrap();
        let id = world.waits_no_longer("fold").to_string();
        let why = world.why(&id);
        assert_eq!(told(&why), [LanesDown], "{why:#?}");
        assert_eq!(why.held_by[0].until, tried_at, "{why:#?}");
        assert!(!world.lanes_claim_at_once(&id));
    }
}

#[test]
fn an_issue_past_the_listing_is_held_by_that_only_while_no_priority_has_lanes_read_it() {
    for (with_a_unit, priority) in [(false, 0), (false, 5), (true, 0), (true, 5)] {
        let world = World::with_issues();
        let run = world.up(Up::default());
        for _ in 0..lane::ISSUE_LIST_LIMIT {
            world.issue("Press", "", &[READY]);
        }
        let past = world.issue("Fold", "", &[READY]);
        let key = lane::issue_key(REPO, past.rsplit_once('#').unwrap().1.parse().unwrap());
        let mut store = world.store();
        let mut tracker = Tracker::new(&mut store);
        if with_a_unit {
            let new = NewUnit {
                title: "Fold",
                kind: "issue",
                labels: &[READY.to_owned()],
                ..NewUnit::default()
            };
            tracker.ensure_outside(&key, &new, start()).unwrap();
        }
        tracker
            .prioritize_issue(&key, tracker::NewPriority::Exactly(priority), start())
            .unwrap();
        world.clock.advance(MINUTE);
        let mut seen = world.seen();
        let listing = &mut seen.listed[0].listing;
        listing.issues.retain(|issue| issue.title != "Fold");
        listing.complete = false;

        let why = world.why_seeing(&past, &seen).unwrap();
        let read_by_itself = priority > 0;
        let expected: &[Reason] = if read_by_itself {
            &[]
        } else {
            &[PastTheListing]
        };
        assert_eq!(told(&why), expected, "{why:#?}");
        let noted = why
            .notes
            .iter()
            .any(|note| note.contains("its priority, 5"));
        assert_eq!(noted, read_by_itself, "{why:#?}");
        world.a_lane_works(&run, 1, Mode::Once);
        assert_eq!(
            world
                .moves_of(&past)
                .iter()
                .any(|(event, _)| *event == Event::Claim),
            read_by_itself,
            "the first lane and `why` disagree: {why:#?}"
        );
    }
}

#[test]
fn an_issue_in_another_accounts_words_says_that_and_one_of_no_lane_says_which_kind_is_missing() {
    let world = World::with_issues();
    world.up(Up::default());
    let issue = world.issue("Fold", "", &[READY]);
    let line = format!("{issue} waits on {}", lane::NOT_THE_FACTORYS_WORDS);
    let waits = world.state().join(crate::issue_needs::ISSUE_WAITS);
    std::fs::write(waits, json!([line]).to_string()).unwrap();
    assert_eq!(told(&world.why(&issue)), [OthersWords]);

    let approver = lane::WAITS_FOR_AN_APPROVER;
    let line = format!("{issue} waits on {approver}{READY}: tri has the role triage");
    let waits = world.state().join(crate::issue_needs::ISSUE_WAITS);
    std::fs::write(waits, json!([line]).to_string()).unwrap();
    let why = world.why(&issue);
    assert_eq!(told(&why), [LabelNotCounted]);
    assert!(why.held_by[0].why.contains("tri has the role triage"));

    let line = format!("{issue} waits on {}", lane::EDITED_AFTER_APPROVAL);
    let waits = world.state().join(crate::issue_needs::ISSUE_WAITS);
    std::fs::write(waits, json!([line]).to_string()).unwrap();
    let why = world.why(&issue);
    assert_eq!(told(&why), [LabelNotCounted]);
    assert!(why.held_by[0].why.contains(lane::EDITED_AFTER_APPROVAL));
    assert!(
        why.held_by[0]
            .ends_when
            .contains("after reading the changes")
    );

    let by_hand = world.unit("Pack", &[]);
    let why = world.why(&by_hand.to_string());
    assert_eq!(told(&why), [NoLane], "{why:#?}");
    assert!(why.held_by[0].ends_when.contains("`up --kind`"));
    assert!(!world.lanes_claim_at_once(&by_hand.to_string()));
}

#[test]
fn a_parked_issue_is_held_by_that_until_its_time_is_up() {
    let world = World::with_issues();
    world.up(Up::default());
    let issue = world.issue("Fold", "", &[READY]);
    let key = lane::issue_key(REPO, issue.rsplit_once('#').unwrap().1.parse().unwrap());
    let park = |until| {
        Tracker::new(&mut world.store())
            .park_issue(&key, until, start())
            .unwrap();
    };
    park(None);
    let why = world.why(&issue);
    assert_eq!(told(&why), [Parked], "{why:#?}");
    assert!(why.held_by[0].ends_when.contains("`tracker unpark"));
    park(Some(minutes(30)));
    assert_eq!(world.why(&issue).held_by[0].until, Some(minutes(30)));
    world.clock.advance(SignedDuration::from_mins(30));
    assert_eq!(told(&world.why(&issue)), []);
}

#[test]
fn a_factory_hold_kept_from_an_earlier_look_does_not_hide_what_blocks_the_issue_since() {
    let world = World::with_issues();
    world.up(Up::default());
    let issue = world.issue("Fold", "", &[READY]);
    let key = lane::issue_key(REPO, issue.rsplit_once('#').unwrap().1.parse().unwrap());
    let holds = json!([{"cause": "c", "since": start(), "issues": {key: "kept for later"}}]);
    let holds_at = world.state().join(crate::issue_needs::FACTORY_HOLDS);
    std::fs::write(holds_at, holds.to_string()).unwrap();
    assert_eq!(told(&world.why(&issue)), [FactoryHold]);
    let waits = json!([format!("{issue} waits on #7 (open)")]);
    let waits_at = world.state().join(crate::issue_needs::ISSUE_WAITS);
    std::fs::write(waits_at, waits.to_string()).unwrap();
    assert_eq!(told(&world.why(&issue)), [FactoryHold, Prerequisite]);
}

#[test]
fn what_nothing_holds_names_what_lanes_take_before_it_and_how_old_the_listing_is() {
    let world = World::with_issues();
    world.up(Up::default());
    let first = world.issue("Press", "", &[READY]);
    world.issue("Kept for later", "", &[READY]);
    let last = world.issue("Fold", "", &[READY]);
    world.looks_for_needs();
    let seen = world.seen();
    world.clock.advance(SignedDuration::from_mins(7));
    let why = world.why_seeing(&last, &seen).unwrap();
    assert_eq!(told(&why), []);
    let ahead: Vec<_> = why.ahead.iter().flatten().collect();
    assert_eq!(ahead.len(), 1, "{why:#?}");
    assert_eq!(ahead[0].issue.as_deref(), Some(first.as_str()));
    assert_eq!(why.listed[0].age_seconds, 7 * 60);
    let text = why.human();
    for says in ["lanes take 1 before it", "\"Press\"", "7m ago"] {
        assert!(text.contains(says), "{says} is not in {text}");
    }

    let world = World::with_a_queue();
    world.up(Up::default());
    let first = world.unit("press", &[]);
    let last = world.unit("fold", &[]);
    let why = world.why(&last.to_string());
    let ahead: Vec<_> = why.ahead.iter().flatten().collect();
    assert_eq!(ahead.len(), 1, "{why:#?}");
    assert_eq!(ahead[0].unit, Some(first));
    let why = world.why(&first.to_string());
    assert!(why.human().contains("the next free lane takes it"));
}

#[test]
fn the_longest_reason_is_first_and_a_person_outlasts_every_known_time() {
    let held = |reason, lasts| Held::new(reason, lasts, "", "");
    let mut all = [
        held(UsagePause, Lasts::Until(minutes(30))),
        held(LandingQueueFull, Lasts::WhileOthersWork),
        held(Prerequisite, Lasts::Until(minutes(600))),
        held(Stuck, Lasts::UntilSomeoneActs),
    ];
    Held::longest_first(&mut all, SignedDuration::from_mins(60), start());
    let order: Vec<Reason> = all.iter().map(|held| held.reason).collect();
    assert_eq!(order, [Stuck, Prerequisite, LandingQueueFull, UsagePause]);
}

#[test]
fn json_has_one_fixed_word_for_each_reason() {
    assert_eq!(
        Reason::words(),
        "done, dropped, taken, waiting, stuck, parked, closed, unlabelled, not_listed, past_the_listing, listing_not_read, prerequisite, others_words, label_not_counted, factory_hold, held_elsewhere, closing_draft, left_running, kept_for_its_session, no_run, no_lane, other_labels, approved_by_others, stop_time, lanes_down, held_by_hand, held_by_up, outside_hours, finishing, run_moves, landing_queue_full, wont_fit, usage_pause, github_outage, github_limit"
    );
    let world = World::with_a_queue();
    let id = world.unit("fold", &[]);
    let told: Value = serde_json::to_value(world.why(&id.to_string())).unwrap();
    assert_eq!(told["unit"], id.0);
    assert_eq!(told["ahead"], Value::Null);
    let held = &told["held_by"][0];
    assert_eq!(held["reason"], "no_run");
    assert_eq!(held["until"], Value::Null);
    assert!(held["why"].is_string() && held["ends_when"].is_string());
}

#[test]
fn a_line_is_refused_with_what_to_call_where_the_factory_tells_of_none_and_as_a_unit_where_no_file_is()
 {
    let world = World::with_a_queue();
    let refused = |name: &str| {
        let which: UnitName = format!("{}/{name}:1", world.repo().display())
            .parse()
            .unwrap();
        let out = Output::of(false);
        let error = world
            .factory
            .answers_why(&which, &world.state(), &start, out);
        format!("{:#}", error.unwrap_err())
    };
    std::fs::write(world.repo().join("file"), "a\n").unwrap();
    let no_function = refused("file");
    assert!(no_function.contains("recaps::register"), "{no_function}");
    assert!(
        no_function.contains("Factory::why_tells_of_lines"),
        "{no_function}"
    );
    let no_file = refused("nowhere");
    assert!(no_file.contains("there is no file"), "{no_file}");
}

#[test]
fn a_kept_unit_whose_wait_is_over_is_ahead_of_no_other() {
    let world = World::with_a_queue();
    world.up(Up::default());
    let press = NewUnit {
        title: "press",
        kind: "unit",
        priority: 1,
        ..NewUnit::default()
    };
    let kept = Tracker::new(&mut world.store())
        .ensure("wish-1", &press, start())
        .unwrap()
        .id();
    let input = r#"{"on":[{"time":"2020-01-01T00:00:00Z"}],"wake_on_stalled":false}"#;
    let claim = Tracker::new(&mut world.store())
        .claim("lane-9", TTL, start())
        .unwrap()
        .unwrap();
    assert_eq!(claim.unit.id, kept);
    world.sql(&format!(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         VALUES ({kept}, 1, 0, 'wait', '{input}', {})",
        start().as_millisecond()
    ));
    Tracker::new(&mut world.store())
        .suspend(kept, 1, "waits", start())
        .unwrap();
    let after = world.waits_no_longer("fold").to_string();
    let ahead = || {
        let why = world.why(&after);
        let units = why.ahead.unwrap().into_iter().filter_map(|line| line.unit);
        units.collect::<Vec<_>>()
    };
    assert_eq!(ahead(), [kept]);
    let filed = tracker::FiledAs {
        key: String::from("wish-1"),
        shown: String::from("wish 1"),
    };
    let mut store = world.store();
    let mut tracker = Tracker::new(&mut store);
    tracker
        .begin_to_file_a_wish("asked-here", "digest", start())
        .unwrap();
    tracker
        .wish_is_filed("asked-here", "digest", &filed, start())
        .unwrap();
    assert_eq!(ahead(), []);
}
