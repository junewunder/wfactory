use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use tracker::{FACTORY_ACTOR, FencePullRequest, NewFence, Outside, Tracker};

use crate::status::{Listed, Queue, QueueSeen};
use crate::{Gh, Hand, IssueQueue, NewUnit, On, SignedDuration, Timestamp, UnitId, UnitState};

const QUEUE: IssueQueue = IssueQueue {
    repository: |_| Ok(String::from("o/r")),
    label: "ready",
    kind: "issue",
    prerequisites: None,
    holds: None,
};

struct World {
    dir: tempfile::TempDir,
    store: store::Store,
    now: Timestamp,
    open: BTreeMap<u64, Vec<u64>>,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncase \"$*\" in\n*IssueStates*issue\\(number:404\\)*) echo 'Could not resolve to an Issue' >&2; exit 1;;\n*IssueStates*) echo asked >> '{0}/asked'; exec cat '{0}/states';;\n*IssueRecords*) exec cat '{0}/records';;\n*/pulls/*) exec echo '{{\"state\":\"open\"}}';;\n'pr close '*) echo \"$*\" >> '{0}/closes'; if test -e \"{0}/refuse-$3\"; then echo 'unavailable' >&2; exit 1; fi;;\n*) exec cat '{0}/list';;\nesac\n",
                dir.path().display()
            ),
        )
        .unwrap();
        let store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let mut world = World {
            dir,
            store,
            now: Timestamp::from_second(1_800_000_000).unwrap(),
            open: BTreeMap::new(),
        };
        world.states(&[]);
        world
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn write(&self, name: &str, answer: &Value) {
        std::fs::write(self.path().join(name), answer.to_string()).unwrap();
    }

    fn lists(&mut self, open: &[(u64, &[u64])]) {
        self.open = open.iter().map(|(n, on)| (*n, on.to_vec())).collect();
        let listed: Vec<Value> = self
            .open
            .keys()
            .map(|n| json!({"number": n, "title": format!("task {n}"), "state": "OPEN"}))
            .collect();
        self.write("list", &json!(listed));
        let records: serde_json::Map<String, Value> = self
            .open
            .iter()
            .map(|(n, on)| {
                let blockers: Vec<Value> = on
                    .iter()
                    .map(|on| {
                        json!({"number": on, "state": "OPEN", "repository": {"nameWithOwner": "o/r"}})
                    })
                    .collect();
                let record = json!({
                    "number": n, "title": format!("task {n}"), "state": "OPEN",
                    "labels": {"nodes": [{"name": "ready"}]},
                    "blockedBy": {"totalCount": blockers.len(), "nodes": blockers}
                });
                (format!("i{n}"), record)
            })
            .collect();
        self.write("records", &json!({"data": {"repository": records}}));
    }

    fn states(&mut self, states: &[(u64, &str)]) {
        let states: serde_json::Map<String, Value> = states
            .iter()
            .map(|(n, state)| {
                let closer = json!({
                    "__typename": "PullRequest", "number": n + 100, "state": "MERGED",
                    "repository": {"nameWithOwner": "o/r"}
                });
                let stands = json!({
                    "number": n, "state": state,
                    "stateReason": (*state == "CLOSED").then_some("COMPLETED"),
                    "timelineItems": {"nodes": [{"closer": closer}]}
                });
                (format!("i{n}"), stands)
            })
            .collect();
        self.write("states", &json!({"data": {"repository": states}}));
    }

    fn unit(&mut self, number: u64) -> UnitId {
        let now = self.now;
        self.tracker()
            .ensure_outside(
                &crate::issue_key("o/r", number),
                &NewUnit {
                    title: "task",
                    kind: QUEUE.kind,
                    labels: &[QUEUE.label.into()],
                    ..NewUnit::default()
                },
                now,
            )
            .unwrap()
            .id()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn has_an_origin(&self) {
        self.git(&["init", "-q", "--bare", "-b", "main", "origin.git"]);
        self.git(&["init", "-q", "-b", "main"]);
        self.git(&["remote", "add", "origin", "origin.git"]);
    }

    fn released_with_a_draft(&mut self, number: u64, pull_request: u64) -> UnitId {
        let unit = self.unit(number);
        let key = crate::issue_key("o/r", number);
        let message = format!("Take it\n\n{}: {key}", lane::CLAIM_TRAILER);
        self.git(&["commit", "-q", "--allow-empty", "-m", &message]);
        let fence = NewFence {
            repo: "o/r".into(),
            issue: number,
            claim: self.git(&["rev-parse", "HEAD"]),
        };
        let now = self.now;
        let claim = self
            .tracker()
            .claim_outside_fenced(
                "lane",
                SignedDuration::from_hours(1),
                now,
                &Outside::new(&key, "task", QUEUE.kind),
                &fence,
            )
            .unwrap()
            .unwrap();
        assert_eq!(claim.unit.id, unit);
        let branch = tracker::branch_of(self.store.sql().unwrap(), unit).unwrap();
        self.git(&["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")]);
        let draft = FencePullRequest {
            number: pull_request,
            url: format!("https://github.com/o/r/pull/{pull_request}"),
        };
        let mut tracker = self.tracker();
        tracker.fence_opened(unit, claim.attempt, &draft).unwrap();
        tracker
            .release(unit, claim.attempt, "handed back", now)
            .unwrap();
        unit
    }

    fn closes_to_retry(&self) -> Vec<(i64, i64, String)> {
        self.store
            .sql()
            .unwrap()
            .prepare("SELECT unit, pull_request, note FROM draft_close ORDER BY unit")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn tracker(&mut self) -> Tracker<'_> {
        Tracker::new(&mut self.store)
    }

    fn state(&mut self, unit: UnitId) -> UnitState {
        self.tracker().show(unit).unwrap().0.state
    }

    fn pass(&mut self) -> Result<(), String> {
        self.with_hand(|hand| hand.issue_needs(QUEUE))
    }

    fn with_hand<T>(&mut self, act: impl FnOnce(&mut Hand<'_>) -> T) -> T {
        self.now += SignedDuration::from_mins(2);
        let now = self.now;
        let gh = Gh {
            program: self.path().join("gh"),
            ..Gh::on(lane::VirtualClock::new(now))
        };
        let dir = self.dir.path();
        act(&mut Hand {
            store: &mut self.store,
            state_dir: dir,
            clock: &|| now,
            root: Some(dir.to_path_buf()),
            gh,
            scopes: None,
            owner_checks: Vec::new(),
            checks_by_eye: Vec::new(),
            deciding_files: None,
            issue_queues: Vec::new(),
            starts: Default::default(),
            default_branch: crate::hand::DefaultBranch {
                remote: "origin".into(),
                name: "main".into(),
                ..crate::hand::DefaultBranch::default()
            },
            memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
            slot_limits: Default::default(),
            runs_checks_with: None,
            offers: crate::mcp::ToolsOffered::default(),
            answer_by: None,
            guards: Vec::new(),
            owner_jobs: Vec::new(),
            default_worker: None,
            stack_gates: Vec::new(),
            out: crate::output::Output::of(false),
        })
    }

    fn status(&mut self) -> Queue {
        let issues = self
            .open
            .keys()
            .map(|n| {
                let issue = format!(r#"{{"number":{n},"state":"OPEN","title":"task"}}"#);
                crate::parse_issue("test", &issue).unwrap()
            })
            .collect();
        let seen = QueueSeen {
            listed: vec![Listed {
                repo: "o/r".into(),
                label: QUEUE.label.into(),
                kind: QUEUE.kind.into(),
                approved_by_others: None,
                listing: lane::Listing {
                    at: self.now,
                    issues,
                    complete: true,
                },
            }],
            ..QueueSeen::default()
        };
        crate::status::queue(&mut self.store, self.now, &seen).unwrap()
    }

    fn stale(&mut self) -> Vec<UnitId> {
        self.status().stale.iter().map(|line| line.unit).collect()
    }
}

#[test]
fn a_queued_unit_is_dropped_once_github_says_its_issue_is_closed_and_an_unlabelled_one_stays_stale()
{
    let mut world = World::new();
    let (closed, unlabelled, listed) = (world.unit(1), world.unit(2), world.unit(3));
    let claimed = world.unit(4);
    let now = world.now;
    world
        .tracker()
        .take_unit(claimed, "lane", SignedDuration::from_hours(1), now)
        .unwrap()
        .unwrap();
    world.lists(&[(3, &[])]);
    world.states(&[(1, "CLOSED"), (2, "OPEN"), (4, "CLOSED")]);
    world.pass().unwrap();
    assert_eq!(world.state(closed), UnitState::Dropped);
    assert_eq!(world.state(unlabelled), UnitState::Queued);
    assert_eq!(world.state(listed), UnitState::Queued);
    assert_eq!(
        world.state(claimed),
        UnitState::Claimed,
        "a unit in hand is its program's to end"
    );
    let last = world.tracker().show(closed).unwrap().1.pop().unwrap();
    assert_eq!(last.actor, FACTORY_ACTOR);
    assert_eq!(
        last.note,
        "GitHub says o/r#1 is closed as completed, by pull request #101"
    );
    assert_eq!(world.stale(), [unlabelled]);
}

#[test]
fn an_issue_github_cannot_read_keeps_its_unit_and_holds_no_other_back() {
    let mut world = World::new();
    let (gone, closed) = (world.unit(404), world.unit(1));
    world.lists(&[]);
    world.states(&[(1, "CLOSED")]);
    world.pass().unwrap();
    assert_eq!(world.state(gone), UnitState::Queued);
    assert_eq!(world.state(closed), UnitState::Dropped);
}

#[test]
fn a_listing_cut_short_drops_nothing_and_asks_nothing() {
    let mut world = World::new();
    let unit = world.unit(100_000);
    world.lists(&[]);
    world.states(&[(100_000, "CLOSED")]);
    let page: Vec<Value> = (1..=lane::ISSUE_LIST_LIMIT)
        .map(|n| {
            json!({
                "number": n, "title": "task", "state": "OPEN", "labels": [],
                "createdAt": format!("2026-01-01T00:{:02}:{:02}Z", n / 60, n % 60)
            })
        })
        .collect();
    let records: serde_json::Map<String, Value> = page
        .iter()
        .map(|issue| {
            let mut record = issue.clone();
            record["labels"] = json!({"nodes": []});
            record["blockedBy"] = json!({"totalCount": 0, "nodes": []});
            (format!("i{}", issue["number"]), record)
        })
        .collect();
    let write_endless_pages = format!(
        "#!/bin/sh\ncase \"$*\" in\n*IssueStates*) echo asked >> '{0}/asked'; exec cat '{0}/states';;\n*IssueRecords*) exec cat '{0}/records';;\nesac\necho page >> '{0}/pages'\nwc -l < '{0}/pages' | {{ read n; s=$(printf '%02d' \"$n\"); sed \"s/2026-01-01T/2026-01-${{s}}T/g\" '{0}/list'; }}\n",
        world.path().display()
    );
    os::write_program(world.path().join("gh"), write_endless_pages).unwrap();
    world.write("list", &json!(page));
    world.write("records", &json!({"data": {"repository": records}}));
    world.pass().unwrap();
    let pages = std::fs::read_to_string(world.path().join("pages")).unwrap();
    assert_eq!(pages.lines().count(), lane::ISSUE_PAGES_LIMIT as usize);
    assert!(!world.path().join("asked").exists());
    assert_eq!(world.state(unit), UnitState::Queued);
}

#[test]
fn an_issue_reopened_and_labelled_again_gets_a_new_unit_that_a_lane_can_take() {
    let mut world = World::new();
    let first = world.unit(1);
    world.lists(&[(2, &[1]), (1, &[])]);
    world.pass().unwrap();
    let child = world.unit(2);
    assert_eq!(world.tracker().needed_by(first).unwrap(), [child].into());

    world.lists(&[]);
    world.states(&[(1, "CLOSED"), (2, "OPEN")]);
    world.pass().unwrap();
    assert_eq!(
        (world.state(first), world.state(child)),
        (UnitState::Dropped, UnitState::Queued),
        "a wait the import made from a blocker link keeps no closed issue's unit"
    );

    world.lists(&[(2, &[1]), (1, &[])]);
    world.pass().unwrap();
    let again = world.unit(1);
    assert_ne!(again, first);
    let now = world.now;
    let needs: Vec<On> = world
        .tracker()
        .needs(child, now)
        .unwrap()
        .iter()
        .map(|need| need.on.on())
        .collect();
    assert_eq!(needs, [On::Unit(again)], "the child waits on the new unit");
    let claim = world
        .tracker()
        .claim_outside(
            "lane",
            SignedDuration::from_hours(1),
            now,
            &[Outside::new(
                &crate::issue_key("o/r", 1),
                "task",
                QUEUE.kind,
            )],
        )
        .unwrap()
        .unwrap();
    assert_eq!(claim.unit.id, again);
}

#[test]
fn a_unit_needed_by_hand_is_kept_and_status_names_its_holder_until_that_unit_ends() {
    let mut world = World::new();
    let (closed, holder) = (world.unit(1), world.unit(2));
    let now = world.now;
    world
        .tracker()
        .need(holder, &On::Unit(closed), now)
        .unwrap();
    world.lists(&[(2, &[])]);
    world.states(&[(1, "CLOSED"), (2, "CLOSED")]);
    world.pass().unwrap();
    assert_eq!(world.state(closed), UnitState::Queued);
    let queue = world.status();
    assert_eq!(queue.stale[0].needed_by, [holder]);
    let mut text = String::new();
    queue.human(&mut text);
    let kept = format!(
        "    unit {closed} \"task\" (github:o/r#1), kept even if its issue is closed, because unit {holder} needs it\n"
    );
    assert!(text.contains(&kept), "{text}");

    world.lists(&[]);
    world.pass().unwrap();
    assert_eq!(
        (world.state(closed), world.state(holder)),
        (UnitState::Dropped, UnitState::Dropped),
        "one pass drops the holder and then what it held"
    );
}

#[test]
fn a_dropped_unit_has_its_draft_closed_and_a_refused_close_is_left_to_retry_and_stops_no_other() {
    let mut world = World::new();
    world.has_an_origin();
    let refused = world.released_with_a_draft(1, 201);
    let closed = world.released_with_a_draft(2, 202);
    std::fs::write(world.path().join("refuse-201"), "").unwrap();
    world.lists(&[]);
    world.states(&[(1, "CLOSED"), (2, "CLOSED")]);
    world.pass().unwrap();
    assert_eq!(
        (world.state(refused), world.state(closed)),
        (UnitState::Dropped, UnitState::Dropped)
    );
    let why = |unit: UnitId, number: u64| {
        format!(
            "wf dropped its unit {unit}, which held this issue: GitHub says o/r#{number} is closed as completed, by pull request #{}",
            number + 100
        )
    };
    let mut asked: Vec<String> = std::fs::read_to_string(world.path().join("closes"))
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("pr close "))
        .map(str::to_owned)
        .collect();
    asked.sort();
    assert_eq!(
        asked,
        [
            format!("pr close 201 --comment {}", why(refused, 1)),
            format!("pr close 202 --comment {}", why(closed, 2)),
        ]
    );
    assert_eq!(
        world.closes_to_retry(),
        [(refused.0, 201, why(refused, 1))],
        "a lane or lander retries the refused close"
    );
}
