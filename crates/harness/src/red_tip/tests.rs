#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lane::{Clock, Issues, LaneKind, Mode, Programs};
use tracker::Unit;
use wf::{Check, Cx, IssueQueue, Outcome, Stop, Verdict, json};

use super::*;
use crate::providers::tests::support::fake_gh::FakeGh;
use crate::providers::tests::support::{self, Harness, SessionPlan, exited};

const REPO: &str = "o/r";
const NUMBERS: [u64; 3] = [61, 62, 63];
const GATE: &str = "cargo xtask check";
const FAILING: &str = "failing.txt";

fn compare() -> RedBase {
    RedBase::read(Some("compare")).unwrap()
}

const COMPARING: IssueQueue = IssueQueue {
    repository: |_| Ok(String::from(REPO)),
    holds: Some(|listed| holds_with(&compare(), listed)),
    ..crate::QUEUE
};

const STRICT: IssueQueue = IssueQueue {
    holds: Some(|listed| holds_with(&RedBase::Strict, listed)),
    ..COMPARING
};

fn gates(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let said = cx.session_until_settled(&workspace, &support::ask("say hello"), 1)?;
    let (candidate, ..) = crate::work_of(said).unwrap();
    let gate = Check::Run(crate::gate(&compare()));
    let judged = cx.check(&workspace, &candidate, &[gate])?;
    assert!(matches!(judged, Verdict::Pass(_)), "{judged:?}");
    Ok(Outcome::Finished {
        note: String::from("gated"),
    })
}

struct Queue {
    harness: Harness,
    fake: FakeGh,
}

impl Queue {
    fn new() -> Queue {
        let harness = Harness::new();
        let fake = FakeGh::new(&harness);
        let listed = NUMBERS.map(|number| {
            json!({
                "number": number, "title": format!("issue {number}"), "state": "OPEN",
                "labels": [{"name": crate::READY}]
            })
        });
        let records: serde_json::Map<String, serde_json::Value> = listed
            .iter()
            .map(|issue| {
                let mut record = issue.clone();
                record["labels"] = json!({"nodes": issue["labels"]});
                record["blockedBy"] = json!({"totalCount": 0, "nodes": []});
                (format!("i{}", issue["number"]), record)
            })
            .collect();
        let graph = json!({"data": {"repository": records}}).to_string();
        for file in ["listing", "fresh"] {
            std::fs::write(fake.state.join(file), &graph).unwrap();
        }
        std::fs::write(fake.state.join("issues"), json!(listed).to_string()).unwrap();
        harness.check_does(GATE, |spec| {
            let failing = std::fs::read_to_string(spec.dir.join(FAILING)).unwrap_or_default();
            let output: String = failing
                .lines()
                .map(|name| format!("failed test: tests/t.rs: {name}\n"))
                .collect();
            std::fs::write(&spec.output, output).unwrap();
            vec![exited(i32::from(!failing.is_empty()))]
        });
        for number in NUMBERS {
            harness.plan(SessionPlan::done(&format!("hello from {number}")));
        }
        Queue { harness, fake }
    }

    fn main_fails(&self, tests: &str) -> String {
        support::push_elsewhere(&self.harness.origin, FAILING, tests);
        support::git(&self.harness.root, &["fetch", "-q", "origin"]);
        support::remote_head(&self.harness)
    }

    fn takes(&self) -> usize {
        let mut store = self.harness.store();
        let mut setup = self.harness.setup(&mut store, &self.harness.worker);
        setup.settings.gh = self.fake.shared();
        setup.kind = Some(LaneKind::issues("issues", COMPARING));
        let programs = Programs::new().with(crate::KIND, gates);
        lane::work(&mut setup, &programs, Mode::Once).unwrap().len()
    }

    fn held(&self, queue: IssueQueue) -> BTreeMap<u64, String> {
        let gh = self.fake.shared();
        let issues = Issues::new(&gh, &self.harness.root, REPO);
        queue
            .listing(&issues, &self.harness.store(), self.harness.clock.now())
            .unwrap()
            .factory_holds
            .into_iter()
            .map(|(number, hold)| (number, hold.why))
            .collect()
    }

    fn jobs(&self) -> usize {
        self.harness.os.starts().len()
    }
}

#[test]
fn a_red_tip_holds_every_listed_issue_until_the_tip_moves_and_an_earlier_red_commit_holds_none() {
    let queue = Queue::new();
    let red = queue.main_fails("a\nb\n");
    assert_eq!(queue.takes(), 1, "nothing is known at the tip yet");

    let jobs = queue.jobs();
    assert_eq!(queue.takes(), 0, "the first unit found the tip red");
    let held = queue.held(COMPARING);
    assert!(held.keys().eq(&NUMBERS), "{held:?}");
    for why in held.values() {
        assert!(
            [&red, "tests/t.rs: a", "tests/t.rs: b"]
                .iter()
                .all(|named| why.contains(*named)),
            "{why}"
        );
    }
    assert_eq!(queue.jobs(), jobs, "a hold only reads");
    assert!(queue.held(STRICT).is_empty());
    let gh = queue.fake.shared();
    let issues = Issues::new(&gh, &queue.harness.root, REPO);
    assert!(
        COMPARING.verify(&issues, 62).is_ok(),
        "a repair is taken by its key"
    );

    let still_red = queue.main_fails("a\n");
    assert!(queue.held(COMPARING).is_empty());
    assert_eq!(queue.takes(), 1, "the red commit is no longer the tip");
    assert_eq!(queue.takes(), 0, "that unit found the new tip red too");
    assert!(queue.held(COMPARING)[&63].contains(&still_red));

    queue.main_fails("");
    assert_eq!(queue.takes(), 1, "the branch is mended");
}

#[test]
fn a_gate_that_failed_before_it_named_a_test_points_at_the_unit_that_ran_it() {
    let why = reason(&FailedAt {
        commit: String::from("c0ffee"),
        failures: Vec::new(),
        unit: wf::UnitId(7),
    });
    assert!(why.contains("c0ffee") && why.contains("unit 7"), "{why}");
}
