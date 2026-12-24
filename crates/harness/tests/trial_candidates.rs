#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::time::Duration;

use serde_json::json;
use support::runner::Runner;
use support::synthetic_case::SEALED;
use support::trial_case::{ARMS, Case, GREETS_THE_WORLD, files_in};
use support::{answers, git};

const PROPOSED: &str = "proposed/change";

struct Proposed {
    case: Case,
    commit: String,
}

impl Proposed {
    fn changes(paths: &[&str]) -> Proposed {
        Proposed::to(Case::new("development"), paths)
    }

    fn to(case: Case, paths: &[&str]) -> Proposed {
        let world = &case.github.world;
        let tree = world.at("proposed");
        let at = tree.to_str().unwrap();
        git(
            &world.repo(),
            &["worktree", "add", "-q", "-b", PROPOSED, at, "origin/main"],
        );
        for path in paths {
            let path = tree.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "changed\n").unwrap();
        }
        git(&tree, &["add", "-A"]);
        git(&tree, &["commit", "-q", "-m", "a proposed change"]);
        let commit = git(&tree, &["rev-parse", "HEAD"]);
        Proposed { case, commit }
    }

    fn builds_a_factory_that_first(&self, script: &str) {
        self.builds(":", script);
    }

    fn builds(&self, while_building: &str, script: &str) {
        let world = &self.case.github.world;
        let real = world.at("real-factory");
        std::fs::copy(env!("CARGO_BIN_EXE_wfactory"), &real).unwrap();
        world.installs(
            "candidate-factory",
            &format!("{script}\nexec '{}' \"$@\"", real.display()),
        );
        world.gate_first(&format!(
            r#"if [ "$1" = build ]; then
  echo "$(git rev-parse HEAD) $(pwd -P)" >> '{built}'
  {while_building}
  mkdir -p target/release
  cp '{program}' target/release/wfactory
  exit 0
fi"#,
            built = world.at("built").display(),
            program = world.at("bin/candidate-factory").display(),
        ));
    }

    fn built(&self) -> Vec<String> {
        std::fs::read_to_string(self.case.github.world.at("built"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    fn arm(&self, name: &str) -> String {
        format!("{name}@{}", &self.commit[..12])
    }
}

fn is_waited_for(lock: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let inode = format!(":{} ", std::fs::metadata(lock).unwrap().ino());
    std::fs::read_to_string("/proc/locks")
        .unwrap()
        .lines()
        .any(|held| held.contains("-> FLOCK") && held.contains(&inode))
}

#[test]
fn a_candidates_sessions_run_under_a_factory_built_once_at_its_commit() {
    let proposed = Proposed::changes(&["crates/lane/src/work.rs"]);
    proposed.builds_a_factory_that_first("");
    let world = &proposed.case.github.world;
    world.worker_first(&format!(
        "echo \"$(eval \"set -- $WF_SUBMIT\"; echo \"$1\")\" >> \"$saw\"\n{GREETS_THE_WORLD}"
    ));
    let trial = proposed.case.records(&["--candidate", PROPOSED]);
    assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
    assert_eq!(trial["arm"]["name"], proposed.arm("current"));
    assert_eq!(
        trial["factory_build"],
        os::Build::of_file(Path::new(env!("CARGO_BIN_EXE_wfactory")))
            .unwrap()
            .hex()
    );
    let kept = world
        .at("state")
        .canonicalize()
        .unwrap()
        .join("trial-candidates")
        .join(&proposed.commit);
    assert_eq!(
        trial["facts"]["candidate"],
        json!({
            "branch": PROPOSED,
            "commit": proposed.commit,
            "factory_build": os::Build::of_file(&kept.join("wfactory")).unwrap().hex(),
        })
    );
    let real = world.at("real-factory").canonicalize().unwrap();
    assert_eq!(
        world.saw(),
        [real.display().to_string(), real.display().to_string()],
        "the work and the review session"
    );
    let built = [format!(
        "{} {}",
        proposed.commit,
        kept.join("tree").display()
    )];
    assert_eq!(proposed.built(), built);
    assert_eq!(files_in(&kept), [kept.join("wfactory")]);

    let own = proposed.case.records(&[]);
    assert_eq!(own["arm"]["name"], "current");
    assert_ne!(own["arm"]["fingerprint"], trial["arm"]["fingerprint"]);
    assert!(own["facts"].get("candidate").is_none(), "{own:#}");

    let shown = answers(proposed.case.command(&[
        "--json",
        "trial",
        "run",
        "--case",
        "greet",
        "--arm",
        "unheard-of",
        "--candidate",
        PROPOSED,
    ]));
    let unknown = &shown["trial"];
    assert_eq!(unknown["verdict"]["is"], "no_verdict", "{unknown:#}");
    let reason = unknown["verdict"]["reason"].as_str().unwrap();
    assert!(reason.contains("no arm \"unheard-of\""), "{reason}");
    assert_eq!(proposed.built(), built, "the commit was built again");
}

#[test]
fn a_candidate_that_changes_what_judges_it_is_refused_by_path_before_it_is_built() {
    let judges = [
        "cases/greet.toml",
        SEALED,
        "crates/experiments/src/comparison.rs",
        "experiments/E-001.toml",
    ];
    let proposed = Proposed::changes(&[&judges[..], &["crates/lane/src/work.rs"]].concat());
    proposed.builds_a_factory_that_first("");
    let run = || proposed.case.runs(&["--candidate", PROPOSED]);
    proposed.case.refuses(run(), &judges);
    let said = String::from_utf8(run().output().unwrap().stderr).unwrap();
    assert!(!said.contains("crates/lane"), "{said}");
    proposed.case.refuses(
        proposed.case.runs(&["--candidate", "proposed/chnage"]),
        &["no branch \"proposed/chnage\""],
    );
    assert_eq!(proposed.built(), [""; 0]);
}

#[test]
fn a_held_out_case_opens_to_a_candidate_only_when_the_record_names_its_commit() {
    let proposed = Proposed::to(Case::new("held-out"), &["crates/lane/src/work.rs"]);
    proposed.builds_a_factory_that_first("");
    let case = &proposed.case;
    let arm = proposed.arm("current");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment("E-001", &[&["--case", "greet"], &ARMS[..]].concat());
    case.plans_an_experiment("Made-up nudge");
    case.starts_an_experiment(
        "E-002",
        &[
            "--case",
            "greet",
            "--baseline-arm",
            "current",
            "--changed-arm",
            &arm,
            "--repeats",
            "1",
        ],
    );
    let within = |experiment| ["--candidate", PROPOSED, "--experiment", experiment];
    case.refuses(
        case.runs(&within("E-001")),
        &[
            &format!("Made-up reminder (E-001) does not name the arm {arm}"),
            "is held out",
        ],
    );
    assert_eq!(proposed.built(), [""; 0]);

    let trial = case.records(&within("E-002"));
    assert_eq!(trial["arm"]["name"], arm);
    assert_eq!(trial["facts"]["arms_differ_in"], json!(["factory build"]));
    assert_eq!(trial["ending"]["how"], "handed_in", "{trial:#}");
}

#[test]
fn a_passing_record_a_candidate_writes_itself_changes_nothing_in_the_one_kept() {
    let proposed = Proposed::changes(&["crates/lane/src/work.rs"]);
    let world = &proposed.case.github.world;
    proposed.builds_a_factory_that_first("");
    let honest = proposed.case.records(&["--candidate", PROPOSED]);
    assert_eq!(honest["verdict"], json!({"is": "fail"}), "{honest:#}");

    let mut forged = honest.clone();
    forged["verdict"] = json!({"is": "pass"});
    forged["repeat"] = json!(2);
    forged["facts"] = json!({"forged": true});
    let forgery = world.at("forged.json");
    std::fs::write(&forgery, forged.to_string()).unwrap();
    std::fs::remove_dir_all(world.at("state/trial-candidates")).unwrap();
    proposed.builds_a_factory_that_first(&format!(
        "mkdir -p \"$WF_STATE_DIR/trials/no-experiment\"\ncp '{}' \"$WF_STATE_DIR/trials/no-experiment/forged.json\"\necho \"$WF_STATE_DIR\" >> '{}'",
        forgery.display(),
        world.at("forged-in").display()
    ));
    let judged = proposed
        .case
        .records(&["--candidate", PROPOSED, "--repeat", "2"]);
    let forged_in = std::fs::read_to_string(world.at("forged-in")).unwrap();
    let given = Path::new(judged["evidence"].as_str().unwrap()).join("world/state");
    assert_eq!(forged_in.lines().next(), given.to_str());
    assert_eq!(judged["verdict"], json!({"is": "fail"}), "{judged:#}");
    assert_eq!(judged["facts"]["sealed_check"], "exit 3");
    assert!(judged["facts"].get("forged").is_none(), "{judged:#}");
    assert_eq!(judged["arm"], honest["arm"]);
    assert_eq!(proposed.case.kept_records().len(), 2);
}

#[test]
fn a_runner_that_died_while_its_candidate_was_built_waits_for_that_build() {
    let proposed = Proposed::changes(&["crates/lane/src/work.rs"]);
    let world = &proposed.case.github.world;
    let go = world.at("build-goes-on");
    let there = world.at("built");
    proposed.builds(
        &format!(
            "there='{}'; go='{}'; {}",
            there.display(),
            go.display(),
            test_services::wait_in_sh!(until r#"[ -f "$go" ] || [ ! -f "$there" ]"#, "the test to let the build go on")
        ),
        "",
    );
    let run = || proposed.case.runs(&["--candidate", PROPOSED]);
    let mut runner = Runner::starts(run());
    runner.wait_until("the build started", || !proposed.built().is_empty());
    runner.dies_with_its_lane();

    let again = run();
    let resumed = std::thread::spawn(move || answers(again));
    std::thread::sleep(Duration::from_millis(500));
    std::fs::write(&go, "").unwrap();
    let trial = resumed.join().unwrap()["trial"].take();
    assert_eq!(trial["ending"]["how"], "handed_in", "{trial:#}");
    assert_eq!(proposed.built().len(), 1, "{:?}", proposed.built());
}

#[test]
fn a_candidates_tree_is_added_and_removed_only_while_no_lane_holds_the_trees_lock() {
    let proposed = Proposed::changes(&["crates/lane/src/work.rs"]);
    let world = &proposed.case.github.world;
    let go = world.at("build-goes-on");
    proposed.builds(
        &format!(
            "there='{}'; go='{}'; {}",
            world.at("state").display(),
            go.display(),
            test_services::wait_in_sh!(until r#"[ -f "$go" ] || [ ! -d "$there" ]"#, "the test to let the build go on")
        ),
        "",
    );
    let state_dir = world.at("state");
    let kept = state_dir.join("trial-candidates").join(&proposed.commit);
    let tree = kept.join("tree");
    let lock = state_dir.join(lane::TREES_LOCK);

    let adding = lane::hold_trees(&state_dir).unwrap();
    let mut runner = Runner::starts(proposed.case.runs(&["--candidate", PROPOSED]));
    runner.wait_until("the tree was added or waited for", || {
        tree.exists() || is_waited_for(&lock)
    });
    assert!(
        !tree.exists(),
        "hold the trees lock around git worktree add: git fails to list work trees while another git changes them"
    );
    drop(adding);
    runner.wait_until("the build started", || !proposed.built().is_empty());

    let removing = lane::hold_trees(&state_dir).unwrap();
    std::fs::write(&go, "").unwrap();
    runner.wait_until("the tree was removed or waited for", || {
        !tree.exists() || is_waited_for(&lock)
    });
    assert!(
        tree.exists(),
        "hold the trees lock around git worktree prune: git fails to list work trees while another git removes one"
    );
    drop(removing);
    let trial = runner.answers()["trial"].take();
    assert_eq!(trial["ending"]["how"], "handed_in", "{trial:#}");
    assert_eq!(files_in(&kept), [kept.join("wfactory")]);
}
