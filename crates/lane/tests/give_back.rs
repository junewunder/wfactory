#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::SignedDuration;
use jobs::{Jobs, Request};
use lane::{Clock, Cx, Mode, Outcome, PLACE_STEP, Programs, Stop, Tidied, Wait};
use machines::unit::State;
use os::{Disk, Observed};
use support::{GREETING, Harness, exited, git};
use tracker::{NewQuestion, On, QuestionRef, Tracker, Unit, UnitId};

const GIB: u64 = 1 << 30;
const BUILT: &str = "target/debug/out";
const NOTE: &str = "told-owner.json";
const PLACED: &str = "target/placed[1].a";
const TRACKED: &str = "target/tracked.txt";
const NESTED: &str = "target/nested";
const QUESTION: &str = "which-way";

fn builds_then_waits(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let tree = &workspace.path;
    cx.gather(&workspace, "inputs.md", |_| {
        Ok::<_, String>(String::from("read me"))
    })?;
    for (file, content) in [
        (BUILT, "built"),
        (PLACED, "placed"),
        ("untracked.txt", "not committed"),
        (GREETING, "half a greeting"),
    ] {
        let path = tree.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    std::fs::write(in_git_dir(tree, NOTE), "try it").unwrap();
    cx.wait_on(Wait::on([On::Question(QuestionRef::Name(String::from(
        QUESTION,
    )))]))?;
    Ok(Outcome::Finished {
        note: String::from("answered"),
    })
}

fn in_git_dir(tree: &Path, name: &str) -> PathBuf {
    PathBuf::from(git(
        tree,
        &["rev-parse", "--path-format=absolute", "--git-path", name],
    ))
}

fn programs() -> Programs {
    Programs::new().with("unit", builds_then_waits)
}

fn waiting_units(count: i64) -> Harness {
    let harness = Harness::new();
    support::push_elsewhere(&harness.origin, ".gitignore", "target/\n");
    Tracker::new(&mut harness.store())
        .add_question(
            &NewQuestion {
                title: "Which way?",
                name: Some(QUESTION),
                ..NewQuestion::default()
            },
            harness.clock.now(),
        )
        .unwrap();
    for id in 1..=count {
        Tracker::new(&mut harness.store())
            .add("build it", "", "unit", harness.clock.now())
            .unwrap();
        let mut store = harness.store();
        let settled = lane::work(
            &mut harness.setup(&mut store, &harness.worker),
            &programs(),
            Mode::Once,
        )
        .unwrap();
        assert_eq!(settled[0].outcome_name(), "suspended", "{settled:?}");
        assert_eq!(built_in(&harness), (1..=id).collect::<Vec<_>>());
        harness.clock.advance(SignedDuration::from_mins(1));
    }
    harness
}

fn tree(harness: &Harness, unit: i64) -> PathBuf {
    lane::work_tree(&harness.state_dir, UnitId(unit), 1)
}

fn built_in(harness: &Harness) -> Vec<i64> {
    (1..10)
        .filter(|unit| tree(harness, *unit).join(BUILT).exists())
        .collect()
}

fn free_grows_with_each_tree_given_back(harness: &Harness, first: u64, each: u64) {
    let trees: Vec<PathBuf> = built_in(harness)
        .into_iter()
        .map(|unit| tree(harness, unit).join(BUILT))
        .collect();
    harness.os.on_disk(move || {
        let gone = trees.iter().filter(|built| !built.exists()).count() as u64;
        Ok(Disk {
            free: (first + each * gone) * GIB,
            total: 1000 * GIB,
        })
    });
}

fn tidy(harness: &Harness) -> Tidied {
    let mut store = harness.store();
    lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap()
}

#[test]
fn tidy_gives_back_the_oldest_waits_first_and_stops_above_the_warning_floor() {
    let harness = waiting_units(3);
    harness
        .sql()
        .execute(
            "UPDATE effect SET started_at = started_at - 3600000 WHERE unit = 2 AND kind = 'wait'",
            [],
        )
        .unwrap();
    free_grows_with_each_tree_given_back(&harness, 12, 5);
    let (tidied, log) = support::captured(|| tidy(&harness));
    assert_eq!(
        tidied.gave_back,
        [tree(&harness, 2), tree(&harness, 1)],
        "the unit that waited longest goes first"
    );
    assert_eq!(built_in(&harness), [3]);
    assert_eq!(log.named("tidy.gave_back").len(), 2);
    assert!(tidy(&harness).gave_back.is_empty());
}

#[test]
fn tidy_keeps_every_tree_while_free_space_is_above_the_warning_floor() {
    let harness = waiting_units(1);
    free_grows_with_each_tree_given_back(&harness, 20, 5);
    assert!(tidy(&harness).gave_back.is_empty());
    assert_eq!(built_in(&harness), [1]);
}

#[test]
fn tidy_leaves_the_tree_of_a_waiting_unit_whose_job_still_runs() {
    let harness = waiting_units(2);
    free_grows_with_each_tree_given_back(&harness, 12, 1);
    harness.check_ends(
        "sweep",
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    Jobs::new(&mut harness.store(), &*harness.os)
        .launch(
            &request(&harness, Some("t1.a1.s9")),
            "test",
            harness.clock.now(),
        )
        .unwrap();
    assert_eq!(tidy(&harness).gave_back, [tree(&harness, 2)]);
    assert_eq!(built_in(&harness), [1]);
}

fn request(harness: &Harness, tag: Option<&str>) -> Request {
    Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("sweep")],
        dir: harness.root.clone(),
        env: BTreeMap::new(),
        output_dir: harness.state_dir.join("test-jobs"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(10),
        time_limit: None,
        tag: tag.map(str::to_owned),
    }
}

#[test]
fn giving_back_leaves_uncommitted_work_and_the_harness_own_files_and_the_unit_resumes() {
    let harness = waiting_units(1);
    let tree = tree(&harness, 1);
    let placed = format!(r#"{{"placed":"files","files":["{PLACED}"]}}"#);
    let sql = harness.sql();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 99, ?1, '{}', 0)",
        [PLACE_STEP],
    )
    .unwrap();
    sql.execute(
        "UPDATE effect SET result = ?1, ended_at = 0 WHERE unit = 1 AND seq = 99",
        [&placed],
    )
    .unwrap();
    std::fs::write(tree.join(TRACKED), "tracked").unwrap();
    git(&tree, &["add", "-f", TRACKED]);
    let linked_to = harness.dir.path().join("owners-data");
    std::fs::create_dir(&linked_to).unwrap();
    std::fs::write(linked_to.join("data"), "the owner's").unwrap();
    std::os::unix::fs::symlink(&linked_to, tree.join("target/link")).unwrap();
    git(&tree, &["init", "-q", NESTED]);
    std::fs::write(tree.join(NESTED).join("work"), "in its own repository").unwrap();
    let status = git(&tree, &["status", "--porcelain"]);
    assert!(status.contains(GREETING) && status.contains("untracked.txt"));
    free_grows_with_each_tree_given_back(&harness, 1, 0);
    assert_eq!(tidy(&harness).gave_back, std::slice::from_ref(&tree));
    assert!(!tree.join(BUILT).exists());
    let read = |path: PathBuf| std::fs::read_to_string(path).unwrap();
    assert_eq!(git(&tree, &["status", "--porcelain"]), status);
    assert_eq!(read(tree.join(GREETING)), "half a greeting");
    assert_eq!(read(tree.join("untracked.txt")), "not committed");
    assert_eq!(read(tree.join(".gitignore")), "target/\n");
    assert_eq!(read(lane::gathered_dir(&tree).join("inputs.md")), "read me");
    assert_eq!(read(tree.join(PLACED)), "placed");
    assert_eq!(read(tree.join(TRACKED)), "tracked");
    assert!(!tree.join("target/link").exists());
    assert_eq!(read(linked_to.join("data")), "the owner's");
    assert_eq!(
        read(tree.join(NESTED).join("work")),
        "in its own repository"
    );
    assert_eq!(read(in_git_dir(&tree, NOTE)), "try it");
    Tracker::new(&mut harness.store())
        .answer(
            &QuestionRef::Name(String::from(QUESTION)),
            None,
            "left",
            harness.clock.now(),
        )
        .unwrap();
    let mut store = harness.store();
    let settled = lane::work(
        &mut harness.setup(&mut store, &harness.worker),
        &programs(),
        Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "finished", "{settled:?}");
    let unit = Tracker::new(&mut store).show(UnitId(1)).unwrap().0;
    assert_eq!((unit.state, unit.attempt), (State::Done, 1));
}

fn runs_a_check(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    cx.run(
        &workspace,
        lane::Run {
            name: String::from("build"),
            command: vec![String::from("build")],
            time_limit: SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        },
    )?;
    Ok(Outcome::Finished {
        note: String::from("built"),
    })
}

#[test]
fn a_lane_waiting_for_disk_space_gives_back_what_waiting_units_built() {
    let harness = waiting_units(2);
    harness.check_ends("build", vec![exited(0)]);
    let claim = harness.claim("build another");
    free_grows_with_each_tree_given_back(&harness, 5, 6);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let settled = lane::work_one(
        &mut setup,
        &Programs::new().with("unit", runs_a_check),
        &claim,
    );
    assert_eq!(settled.outcome_name(), "finished", "{settled:?}");
    assert!(built_in(&harness).is_empty());
}

fn builds_in_what_its_lane_keeps(tree: &lane::PrepareTree<'_>) -> Result<(), String> {
    std::fs::create_dir_all(tree.kept.join("prepared")).map_err(|error| error.to_string())
}

#[test]
fn cleaning_leaves_a_waiting_units_tree_and_has_it_prepared_again_since_what_its_lane_kept_is_gone()
{
    let harness = waiting_units(1);
    let kept = lane::kept_dir(&harness.state_dir, "lane");
    std::fs::create_dir_all(&kept).unwrap();
    let mut store = harness.store();
    let done = lane::Clean {
        store: &mut store,
        os: &*harness.os,
        state_dir: &harness.state_dir,
        root: &harness.root,
        git_limit: lane::DEFAULT_GIT_LIMIT,
        max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
        cache: false,
    }
    .clear(harness.clock.now())
    .unwrap();
    assert_eq!(done.removed, std::slice::from_ref(&kept));
    assert_eq!(done.stays[0].path, tree(&harness, 1));
    assert!(done.stays[0].why.contains("unit 1 is waiting"), "{done:?}");
    assert_eq!(built_in(&harness), [1]);
    Tracker::new(&mut store)
        .answer(
            &QuestionRef::Name(String::from(QUESTION)),
            None,
            "left",
            harness.clock.now(),
        )
        .unwrap();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.prepare = Some(builds_in_what_its_lane_keeps);
    let settled = lane::work(&mut setup, &programs(), Mode::Once).unwrap();
    assert_eq!(settled[0].outcome_name(), "finished", "{settled:?}");
    assert!(kept.join("prepared").is_dir());
}
