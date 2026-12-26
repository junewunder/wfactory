#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use lane::{Check, Cx, Keyed, Outcome, RunCheck, Said, Verdict};
use os::JobSpec;
use support::{Harness, SessionPlan, exited, run_check, starts_of};
use tracker::Unit;

const READS_TXT: &str = "reads-txt";

type Seen<T> = Arc<Mutex<Vec<T>>>;

type RanIn = (
    PathBuf,
    Vec<String>,
    Option<os::Sandbox>,
    BTreeMap<String, String>,
);

fn keyed(name: &str, command: &str, reads: &[&str]) -> RunCheck {
    RunCheck {
        keyed: Some(Keyed::reads(reads.iter().copied()).unwrap()),
        ..run_check(name, command)
    }
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut left = vec![dir.to_path_buf()];
    while let Some(at) = left.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                left.push(path);
            } else {
                found.push(
                    path.strip_prefix(dir)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    found.sort();
    found
}

fn checked_with(
    harness: &Harness,
    writes: &[(&str, &str)],
    check: &RunCheck,
    env: &BTreeMap<String, String>,
) -> Verdict {
    let claim = harness.claim("write a file");
    harness.plan(SessionPlan {
        writes: writes
            .iter()
            .map(|(file, content)| ((*file).to_owned(), (*content).to_owned()))
            .collect(),
        ..SessionPlan::writes("unused.txt", "")
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.passed_env = env.clone();
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("write it")).unwrap()
    else {
        panic!("not done");
    };
    cx.check(&workspace, &candidate, &[Check::Run(check.clone())])
        .unwrap()
}

fn checked(harness: &Harness, writes: &[(&str, &str)], check: &RunCheck) -> Verdict {
    checked_with(harness, writes, check, &path_only())
}

fn path_only() -> BTreeMap<String, String> {
    BTreeMap::from([(String::from("PATH"), String::from("/usr/bin"))])
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    unit: i64,
    effect: i64,
    key: Option<String>,
    verdict: String,
    reused_from: Option<i64>,
}

fn check_rows(harness: &Harness) -> Vec<Row> {
    harness
        .sql()
        .prepare("SELECT unit, effect, key, verdict, reused_from FROM check_run ORDER BY effect")
        .unwrap()
        .query_map([], |row| {
            Ok(Row {
                unit: row.get(0)?,
                effect: row.get(1)?,
                key: row.get(2)?,
                verdict: row.get(3)?,
                reused_from: row.get(4)?,
            })
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn passes(harness: &Harness, command: &str) {
    harness.check_does(command, |_| vec![exited(0)]);
}

#[test]
fn two_commits_that_differ_only_in_a_file_the_check_does_not_read_have_one_key() {
    let harness = Harness::new();
    passes(&harness, "greeting-tests");
    let check = keyed("greeting", "greeting-tests", &["greeting.txt"]);
    checked(&harness, &[("notes.txt", "one")], &check);
    checked(&harness, &[("notes.txt", "two")], &check);
    let rows = check_rows(&harness);
    assert_eq!(rows.len(), 2);
    assert!(rows[0].key.is_some());
    assert_eq!(rows[0].key, rows[1].key);
}

#[test]
fn a_change_to_a_file_it_reads_to_its_command_or_to_the_passed_environment_changes_the_key() {
    let harness = Harness::new();
    passes(&harness, "greeting-tests");
    passes(&harness, "greeting-tests --all");
    let check = keyed("greeting", "greeting-tests", &["greeting.txt"]);
    checked(&harness, &[("notes.txt", "one")], &check);
    checked(&harness, &[("greeting.txt", "hello, world")], &check);
    checked(
        &harness,
        &[("notes.txt", "one")],
        &keyed("greeting", "greeting-tests --all", &["greeting.txt"]),
    );
    let mut env = path_only();
    env.insert(String::from("LANG"), String::from("C.UTF-8"));
    checked_with(&harness, &[("notes.txt", "one")], &check, &env);
    let keys: Vec<Option<String>> = check_rows(&harness)
        .into_iter()
        .map(|row| row.key)
        .collect();
    assert_eq!(keys.len(), 4);
    for (at, key) in keys.iter().enumerate() {
        assert!(key.is_some());
        for other in &keys[at + 1..] {
            assert_ne!(key, other, "{keys:?}");
        }
    }
    assert_eq!(starts_of(&harness, "greeting-tests").len(), 4);
}

#[test]
fn a_keyed_check_that_reads_a_file_it_did_not_name_fails_in_a_fenced_tree_of_exactly_the_selected_files()
 {
    let harness = Harness::new();
    let seen: Seen<RanIn> = Arc::default();
    let kept = seen.clone();
    harness.check_does("reads-notes", move |spec: &JobSpec| {
        kept.lock().unwrap().push((
            spec.dir.clone(),
            files_in(&spec.dir),
            spec.sandbox.clone(),
            spec.env.clone(),
        ));
        if spec.dir.join("notes.txt").exists() {
            vec![exited(0)]
        } else {
            vec![exited(1)]
        }
    });
    let verdict = checked(
        &harness,
        &[("notes.txt", "read me"), ("other.txt", "not read")],
        &keyed("greeting", "reads-notes", &["greeting.txt", "*.md"]),
    );
    assert!(matches!(verdict, Verdict::Fail(_)), "{verdict:?}");
    let seen = seen.lock().unwrap();
    let (dir, files, sandbox, env) = &seen[0];
    assert_eq!(files, &[String::from("greeting.txt")]);
    let sandbox = sandbox.as_ref().expect("a keyed check is started fenced");
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let state = std::path::absolute(&harness.state_dir).unwrap();
    assert_eq!(
        sandbox.hidden,
        vec![home, harness.root.clone(), state.clone()]
    );
    assert_eq!(
        sandbox.writable,
        vec![
            dir.clone(),
            std::path::absolute(lane::kept_dir(&harness.state_dir, "lane")).unwrap()
        ]
    );
    assert!(sandbox.read_only.is_empty());
    assert!(dir.starts_with(state.join(lane::KEYED_DIR)));
    assert!(!dir.exists(), "the tree is removed after the run");
    assert_eq!(env, &path_only());
    let workspace_tree = lane::work_tree(&harness.state_dir, tracker::UnitId(1), 1);
    assert!(support::git(&workspace_tree, &["status", "--porcelain"]).is_empty());
}

#[test]
fn an_unkeyed_check_is_started_with_no_fence() {
    let harness = Harness::new();
    checked(
        &harness,
        &[("greeting.txt", "hello, world")],
        &run_check("greeting", "check-greeting"),
    );
    let spec = &starts_of(&harness, "check-greeting")[0];
    assert_eq!(spec.sandbox, None);
    assert!(spec.env.contains_key(lane::WF_UNIT));
}

#[test]
fn a_second_unit_whose_check_has_the_same_key_runs_nothing_and_its_step_names_the_step_it_reused() {
    let harness = Harness::new();
    passes(&harness, "greeting-tests");
    let check = keyed("greeting", "greeting-tests", &["greeting.txt"]);
    let first = checked(&harness, &[("notes.txt", "one")], &check);
    let (second, capture) =
        support::captured(|| checked(&harness, &[("notes.txt", "two")], &check));
    assert!(matches!(first, Verdict::Pass(_)), "{first:?}");
    assert!(matches!(second, Verdict::Pass(_)), "{second:?}");
    assert_eq!(starts_of(&harness, "greeting-tests").len(), 1);
    let rows = check_rows(&harness);
    assert_eq!(
        (rows[1].unit, rows[1].reused_from, &rows[1].key),
        (2, Some(rows[0].effect), &rows[0].key)
    );
    assert_eq!(capture.named("check.reused").len(), 1);
}

#[test]
fn a_fail_is_run_again_and_no_verdict_is_run_again() {
    let harness = Harness::new();
    harness.check_does("flaky", |_| vec![exited(1)]);
    harness.check_does("missing-tool", |_| vec![exited(127)]);
    for command in ["flaky", "missing-tool"] {
        let check = keyed(command, command, &["greeting.txt"]);
        checked(&harness, &[("notes.txt", "one")], &check);
        checked(&harness, &[("notes.txt", "two")], &check);
        assert_eq!(starts_of(&harness, command).len(), 2, "{command}");
    }
    assert!(
        check_rows(&harness)
            .iter()
            .all(|row| row.reused_from.is_none())
    );
}

#[test]
fn two_runs_by_one_holder_give_an_unchanged_file_the_same_path_and_time_and_a_changed_file_a_newer_time()
 {
    let harness = Harness::new();
    let seen: Seen<(PathBuf, jiff::Timestamp, jiff::Timestamp)> = Arc::default();
    let kept = seen.clone();
    harness.check_does(READS_TXT, move |spec: &JobSpec| {
        let time = |file: &str| {
            jiff::Timestamp::try_from(
                std::fs::metadata(spec.dir.join(file))
                    .unwrap()
                    .modified()
                    .unwrap(),
            )
            .unwrap()
        };
        kept.lock()
            .unwrap()
            .push((spec.dir.clone(), time("greeting.txt"), time("notes.txt")));
        vec![exited(0)]
    });
    let check = keyed("text", READS_TXT, &["*.txt"]);
    checked(&harness, &[("notes.txt", "one")], &check);
    harness.clock.advance(SignedDuration::from_hours(1));
    checked(&harness, &[("notes.txt", "two")], &check);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let ((first_dir, first_greeting, first_notes), (second_dir, second_greeting, second_notes)) =
        (&seen[0], &seen[1]);
    assert_eq!(first_dir, second_dir);
    assert_eq!(first_greeting, second_greeting);
    assert!(
        second_notes > first_notes,
        "{first_notes} then {second_notes}"
    );
}

#[test]
fn a_check_with_no_keyed_writes_the_input_it_wrote_before_this_change() {
    let harness = Harness::new();
    checked(
        &harness,
        &[("greeting.txt", "hello, world")],
        &run_check("greeting", "check-greeting"),
    );
    let (input, commit): (String, String) = harness
        .sql()
        .query_row(
            "SELECT input, json_extract(input, '$.commit') FROM effect WHERE kind = 'check'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        input,
        format!(
            r#"{{"name":"greeting","command":["check-greeting"],"time_limit":"PT5M","memory_max":null,"commit":"{commit}"}}"#
        )
    );
    let check: RunCheck = serde_json::from_str(
        r#"{"name":"greeting","command":["check-greeting"],"time_limit":"PT5M","memory_max":null}"#,
    )
    .unwrap();
    assert_eq!(check.keyed, None);
}

fn greeting_keyed() -> RunCheck {
    keyed("greeting", "greeting-tests", &["greeting.txt"])
}

fn fix_gate_and_land_keyed(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, lane::Stop> {
    let gate = [Check::Run(greeting_keyed())];
    match support::fix_and_gate_with(cx, unit, &gate)? {
        Ok((workspace, checked)) => Ok(support::outcome_of_land(
            cx.land(&workspace, checked, &gate)?,
        )),
        Err(outcome) => Ok(outcome),
    }
}

#[test]
fn a_landing_after_a_rebase_that_moved_only_unread_files_does_not_run_the_landing_check() {
    let harness = Harness::new();
    passes(&harness, "greeting-tests");
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    support::push_elsewhere(&harness.origin, "notes.txt", "moved the branch");
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        fix_gate_and_land_keyed,
        &claim,
    );
    assert!(
        matches!(settled.ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, "greeting-tests").len(), 1);
    assert_eq!(
        support::remote_file(&harness, "notes.txt"),
        "moved the branch"
    );
    let rows = check_rows(&harness);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].reused_from, Some(rows[0].effect));
}

fn other_txt_keyed() -> RunCheck {
    keyed("other", "other-ok", &["other.txt"])
}

fn every_txt_keyed() -> RunCheck {
    keyed("every", "other-ok", &["*.txt"])
}

fn fix_and_land_with(
    cx: &mut Cx<'_>,
    unit: &Unit,
    landing: RunCheck,
) -> Result<Outcome, lane::Stop> {
    match support::fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => Ok(support::outcome_of_land(cx.land(
            &workspace,
            checked,
            &[Check::Run(landing)],
        )?)),
        Err(outcome) => Ok(outcome),
    }
}

fn fix_and_land_reading_other(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, lane::Stop> {
    fix_and_land_with(cx, unit, other_txt_keyed())
}

fn fix_and_land_reading_every_txt(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, lane::Stop> {
    fix_and_land_with(cx, unit, every_txt_keyed())
}

fn landed_onto_a_broken_other(harness: &Harness, program: lane::Program) -> Outcome {
    harness.check_does("other-ok", |spec: &JobSpec| {
        match std::fs::read_to_string(spec.dir.join("other.txt")) {
            Ok(other) if other == "broken" => vec![exited(1)],
            _ => vec![exited(0)],
        }
    });
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    support::push_elsewhere(&harness.origin, "other.txt", "broken");
    let mut store = harness.store();
    let settled = lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        program,
        &claim,
    );
    settled.ended.unwrap()
}

fn branch_broken(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::HandedBack { why } if why.contains("BranchBroken"))
}

#[test]
fn a_failed_keyed_landing_check_whose_key_at_the_branch_is_the_same_is_not_run_there_again() {
    let harness = Harness::new();
    let outcome = landed_onto_a_broken_other(&harness, fix_and_land_reading_other);
    assert!(branch_broken(&outcome), "{outcome:?}");
    assert_eq!(starts_of(&harness, "other-ok").len(), 1);
}

#[test]
fn a_failed_keyed_landing_check_is_run_at_the_branch_in_a_tree_of_its_own_under_the_key_there() {
    let harness = Harness::new();
    let outcome = landed_onto_a_broken_other(&harness, fix_and_land_reading_every_txt);
    assert!(branch_broken(&outcome), "{outcome:?}");
    let runs = starts_of(&harness, "other-ok");
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|spec| {
        spec.dir
            .starts_with(harness.state_dir.join(lane::KEYED_DIR))
    }));
    assert!(!harness.state_dir.join(lane::BASE_DIR).exists());
    let keys: Vec<Option<String>> = check_rows(&harness)
        .into_iter()
        .filter(|row| row.verdict == "fail")
        .map(|row| row.key)
        .collect();
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1]);
}

fn marks_the_tree(tree: &lane::PrepareTree<'_>) -> Result<(), String> {
    std::fs::write(
        tree.tree.join("prepared.mark"),
        tree.kept.to_string_lossy().as_bytes(),
    )
    .map_err(|error| error.to_string())
}

#[test]
fn prepare_runs_on_a_keyed_checks_tree_with_the_holders_kept_folder() {
    let harness = Harness::new();
    let seen: Arc<Mutex<Option<String>>> = Arc::default();
    let kept = seen.clone();
    harness.check_does("greeting-tests", move |spec: &JobSpec| {
        *kept.lock().unwrap() = std::fs::read_to_string(spec.dir.join("prepared.mark")).ok();
        vec![exited(0)]
    });
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.prepare = Some(marks_the_tree);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix")).unwrap() else {
        panic!("not done");
    };
    let verdict = cx
        .check(&workspace, &candidate, &[Check::Run(greeting_keyed())])
        .unwrap();
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    let kept_dir = std::path::absolute(lane::kept_dir(&harness.state_dir, "lane")).unwrap();
    assert_eq!(
        seen.lock().unwrap().clone(),
        Some(kept_dir.to_string_lossy().into_owned())
    );
}

fn brings_in_ignored_files(tree: &lane::PrepareTree<'_>) -> Result<(), String> {
    tree.link(&["data"])?;
    tree.copy(&["settings"])
}

fn has_ignored_files(harness: &Harness) {
    support::push_elsewhere(&harness.origin, ".gitignore", "data/\nsettings\n");
    std::fs::create_dir(harness.root.join("data")).unwrap();
    std::fs::write(harness.root.join("data/set"), "main").unwrap();
    std::fs::write(harness.root.join("settings"), "main").unwrap();
}

fn greeting_checked_after(harness: &Harness, prepare: lane::Prepare) -> Result<Verdict, String> {
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.prepare = Some(prepare);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix")).unwrap() else {
        panic!("not done");
    };
    match cx.check(&workspace, &candidate, &[Check::Run(greeting_keyed())]) {
        Ok(verdict) => Ok(verdict),
        Err(lane::Stop::PrepareFailed { why, .. }) => Err(why),
        Err(other) => panic!("{other:?}"),
    }
}

#[test]
fn a_keyed_check_gets_private_copies_of_what_prepare_copies_or_links() {
    for state_in_the_checkout in [false, true] {
        let mut harness = Harness::new();
        if state_in_the_checkout {
            harness.state_dir = harness.root.join(".wf");
            std::fs::create_dir_all(&harness.state_dir).unwrap();
        }
        has_ignored_files(&harness);
        let root = harness.root.clone();
        harness.check_does("greeting-tests", move |spec: &JobSpec| {
            assert!(!spec.dir.join(".gitignore").exists());
            assert!(!spec.dir.join("data").is_symlink());
            for file in ["data/set", "settings"] {
                let made = spec.dir.join(file);
                assert!(!made.is_symlink(), "{file}");
                assert_eq!(std::fs::read_to_string(&made).unwrap(), "main");
                std::fs::write(&made, "check").unwrap();
                assert_eq!(std::fs::read_to_string(root.join(file)).unwrap(), "main");
            }
            vec![exited(0)]
        });
        let verdict = greeting_checked_after(&harness, brings_in_ignored_files).unwrap();
        assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
        assert_eq!(starts_of(&harness, "greeting-tests").len(), 1);
    }
}

fn is_fenced(tree: &lane::PrepareTree<'_>) -> bool {
    !tree.tree.join(".git").exists()
}

#[test]
fn a_file_the_commit_holds_is_refused_in_a_keyed_checks_tree_whether_or_not_it_reads_it() {
    let prepares: [(&str, lane::Prepare); 2] = [
        ("greeting.txt", |tree| {
            if is_fenced(tree) {
                tree.copy(&["greeting.txt"])?;
            }
            Ok(())
        }),
        (".gitignore", |tree| {
            if is_fenced(tree) {
                tree.link(&[".gitignore"])?;
            }
            Ok(())
        }),
    ];
    for (file, prepare) in prepares {
        let harness = Harness::new();
        has_ignored_files(&harness);
        let why = greeting_checked_after(&harness, prepare).unwrap_err();
        assert!(
            why.contains(file) && why.contains("project itself"),
            "{why}"
        );
        assert!(starts_of(&harness, "greeting-tests").is_empty());
    }
}

fn time_of(path: &Path) -> jiff::Timestamp {
    jiff::Timestamp::try_from(std::fs::symlink_metadata(path).unwrap().modified().unwrap()).unwrap()
}

#[test]
fn an_attribute_or_line_ending_setting_in_the_checkout_does_not_change_the_bytes_in_the_tree() {
    let harness = Harness::new();
    std::fs::write(harness.root.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
    std::fs::write(
        harness.root.join(".git/info/attributes"),
        "*.txt text eol=crlf\n",
    )
    .unwrap();
    support::git(&harness.root, &["config", "core.autocrlf", "true"]);
    let seen: Seen<Vec<u8>> = Arc::default();
    let kept = seen.clone();
    harness.check_does(READS_TXT, move |spec: &JobSpec| {
        kept.lock()
            .unwrap()
            .push(std::fs::read(spec.dir.join("lines.txt")).unwrap());
        vec![exited(0)]
    });
    checked(
        &harness,
        &[("lines.txt", "one\ntwo\n")],
        &keyed("text", READS_TXT, &["*.txt"]),
    );
    assert_eq!(seen.lock().unwrap()[0], b"one\ntwo\n");
}

fn push_raw_name(origin: &Path, name: &[u8], content: &[u8]) {
    use std::os::unix::ffi::OsStrExt;
    let other = origin.with_file_name("raw-names");
    support::git(
        origin.parent().unwrap(),
        &["clone", "-q", origin.to_str().unwrap(), "raw-names"],
    );
    std::fs::write(other.join(std::ffi::OsStr::from_bytes(name)), content).unwrap();
    support::git(&other, &["add", "-A"]);
    support::git(&other, &["commit", "-q", "-m", "a name that is not UTF-8"]);
    support::git(&other, &["push", "-q", "origin", "main"]);
}

#[test]
fn a_file_whose_name_is_not_utf_8_is_written_under_its_own_name() {
    use std::os::unix::ffi::OsStrExt;
    let harness = Harness::new();
    let name: &[u8] = b"caf\xe9.txt";
    push_raw_name(&harness.origin, name, b"raw");
    let seen: Seen<Option<Vec<u8>>> = Arc::default();
    let kept = seen.clone();
    harness.check_does(READS_TXT, move |spec: &JobSpec| {
        kept.lock()
            .unwrap()
            .push(std::fs::read(spec.dir.join(std::ffi::OsStr::from_bytes(name))).ok());
        vec![exited(0)]
    });
    let verdict = checked(
        &harness,
        &[("notes.txt", "one")],
        &keyed("text", READS_TXT, &["*.txt"]),
    );
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(seen.lock().unwrap()[0], Some(b"raw".to_vec()));
}

fn times_seen(
    harness: &Harness,
    command: &str,
    file: &'static str,
) -> Seen<Option<jiff::Timestamp>> {
    let seen: Seen<Option<jiff::Timestamp>> = Arc::default();
    let kept = seen.clone();
    harness.check_does(command, move |spec: &JobSpec| {
        let path = spec.dir.join(file);
        kept.lock()
            .unwrap()
            .push(path.exists().then(|| time_of(&path)));
        vec![exited(0)]
    });
    seen
}

#[test]
fn a_file_gone_from_the_commit_and_back_gets_a_newer_time() {
    let harness = Harness::new();
    let seen = times_seen(&harness, READS_TXT, "back.txt");
    let check = keyed("text", READS_TXT, &["*.txt"]);
    checked(
        &harness,
        &[("back.txt", "same"), ("notes.txt", "one")],
        &check,
    );
    harness.clock.advance(SignedDuration::from_mins(10));
    checked(&harness, &[("notes.txt", "two")], &check);
    harness.clock.advance(SignedDuration::from_mins(10));
    checked(
        &harness,
        &[("back.txt", "same"), ("notes.txt", "three")],
        &check,
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[1], None, "{seen:?}");
    assert!(seen[2].unwrap() > seen[0].unwrap(), "{seen:?}");
}

#[test]
fn a_file_another_check_of_the_holder_selects_keeps_its_time_across_a_run_that_does_not_select_it()
{
    let harness = Harness::new();
    let seen = times_seen(&harness, READS_TXT, "shared.txt");
    passes(&harness, "greeting-only");
    let every = keyed("text", READS_TXT, &["*.txt"]);
    let greeting = keyed("greeting", "greeting-only", &["greeting.txt"]);
    checked(
        &harness,
        &[("shared.txt", "same"), ("notes.txt", "one")],
        &every,
    );
    harness.clock.advance(SignedDuration::from_mins(10));
    checked(
        &harness,
        &[("shared.txt", "same"), ("notes.txt", "two")],
        &greeting,
    );
    harness.clock.advance(SignedDuration::from_mins(10));
    checked(
        &harness,
        &[("shared.txt", "same"), ("notes.txt", "three")],
        &every,
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0], seen[1]);
    assert_eq!(starts_of(&harness, "greeting-only").len(), 1);
}

#[test]
fn a_keyed_check_makes_no_tree_while_a_job_that_ran_in_the_holders_tree_has_not_ended() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let harness = Harness::new();
    harness.check_ends(
        "left-running",
        vec![os::Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let tree = std::path::absolute(
        harness
            .state_dir
            .join(lane::KEYED_DIR)
            .join("lane")
            .join(lane::KEYED_TREE),
    )
    .unwrap();
    std::fs::create_dir_all(&tree).unwrap();
    let left = jobs::Jobs::new(&mut harness.store(), &*harness.os)
        .launch(
            &jobs::Request {
                merge_check: false,
                sandbox: None,
                command: vec![String::from("left-running")],
                dir: tree.clone(),
                env: BTreeMap::new(),
                output_dir: harness.state_dir.join(lane::JOBS_DIR),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                stop_timeout: std::time::Duration::from_secs(10),
                time_limit: None,
                tag: None,
            },
            "test",
            lane::Clock::now(&*harness.clock),
        )
        .unwrap();
    let ended = Arc::new(AtomicBool::new(false));
    let sleeps = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let (os, name, marked) = (harness.os.clone(), left.name.clone(), ended.clone());
    let session_done = Arc::new(AtomicBool::new(false));
    let done = session_done.clone();
    harness.clock.on_sleep(move |_| {
        if done.load(Ordering::SeqCst) && sleeps.fetch_add(1, Ordering::SeqCst) == 3 {
            marked.store(true, Ordering::SeqCst);
            os.set(&name, exited(143));
        }
    });
    let seen_ended = Arc::new(AtomicBool::new(false));
    let (seen, marked) = (seen_ended.clone(), ended.clone());
    harness.check_does("greeting-tests", move |_| {
        seen.store(marked.load(Ordering::SeqCst), Ordering::SeqCst);
        vec![exited(0)]
    });
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix")).unwrap() else {
        panic!("not done");
    };
    session_done.store(true, Ordering::SeqCst);
    let verdict = cx
        .check(&workspace, &candidate, &[Check::Run(greeting_keyed())])
        .unwrap();
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert!(
        seen_ended.load(Ordering::SeqCst),
        "the check started before the job left in its tree had ended"
    );
}

#[test]
fn a_keyed_check_gives_no_times_while_a_job_that_writes_the_holders_kept_folder_from_another_tree_has_not_ended()
 {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    let harness = Harness::new();
    harness.check_ends(
        "left-running",
        vec![os::Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let elsewhere = std::path::absolute(harness.state_dir.join(lane::KEYED_DIR).join("other"))
        .unwrap()
        .join(lane::KEYED_TREE);
    let kept = std::path::absolute(lane::kept_dir(&harness.state_dir, "lane")).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let left = jobs::Jobs::new(&mut harness.store(), &*harness.os)
        .launch(
            &jobs::Request {
                merge_check: false,
                sandbox: Some(os::Sandbox {
                    hidden: Vec::new(),
                    writable: vec![elsewhere.clone(), kept],
                    read_only: Vec::new(),
                }),
                command: vec![String::from("left-running")],
                dir: elsewhere,
                env: BTreeMap::new(),
                output_dir: harness.state_dir.join(lane::JOBS_DIR),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                stop_timeout: std::time::Duration::from_secs(10),
                time_limit: None,
                tag: None,
            },
            "test",
            lane::Clock::now(&*harness.clock),
        )
        .unwrap();
    let ended = Arc::new(AtomicBool::new(false));
    let sleeps = Arc::new(AtomicU32::new(0));
    let session_done = Arc::new(AtomicBool::new(false));
    let (os, name, marked, done) = (
        harness.os.clone(),
        left.name.clone(),
        ended.clone(),
        session_done.clone(),
    );
    harness.clock.on_sleep(move |_| {
        if done.load(Ordering::SeqCst) && sleeps.fetch_add(1, Ordering::SeqCst) == 3 {
            marked.store(true, Ordering::SeqCst);
            os.set(&name, exited(143));
        }
    });
    let seen_ended = Arc::new(AtomicBool::new(false));
    let (seen, marked) = (seen_ended.clone(), ended.clone());
    harness.check_does("greeting-tests", move |_| {
        seen.store(marked.load(Ordering::SeqCst), Ordering::SeqCst);
        vec![exited(0)]
    });
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix")).unwrap() else {
        panic!("not done");
    };
    session_done.store(true, Ordering::SeqCst);
    let verdict = cx
        .check(&workspace, &candidate, &[Check::Run(greeting_keyed())])
        .unwrap();
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert!(
        seen_ended.load(Ordering::SeqCst),
        "the check was given times while a job writing its kept folder ran"
    );
}

fn push_from(origin: &Path, change: impl FnOnce(&Path)) {
    let other = origin.with_file_name("links");
    if other.exists() {
        support::git(&other, &["pull", "-q", "--rebase"]);
    } else {
        support::git(
            origin.parent().unwrap(),
            &["clone", "-q", origin.to_str().unwrap(), "links"],
        );
    }
    change(&other);
    support::git(&other, &["commit", "-q", "-m", "links"]);
    support::git(&other, &["push", "-q", "origin", "main"]);
}

fn gitlink(at: &Path, commit: &str) {
    support::git(
        at,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{commit},sub"),
        ],
    );
}

fn link(at: &Path, target: &str) {
    let _ = std::fs::remove_file(at.join("link.txt"));
    std::os::unix::fs::symlink(target, at.join("link.txt")).unwrap();
    support::git(at, &["add", "link.txt"]);
}

#[test]
fn a_symlink_is_written_as_a_link_and_a_submodule_is_not_written_and_both_are_in_the_key() {
    let harness = Harness::new();
    let first = support::git(&harness.origin, &["rev-parse", "main"]);
    push_from(&harness.origin, |at| {
        link(at, "greeting.txt");
        gitlink(at, &first);
    });
    let seen: Seen<(Option<PathBuf>, bool)> = Arc::default();
    let kept = seen.clone();
    harness.check_does("links", move |spec: &JobSpec| {
        kept.lock().unwrap().push((
            std::fs::read_link(spec.dir.join("link.txt")).ok(),
            std::fs::symlink_metadata(spec.dir.join("sub")).is_ok(),
        ));
        vec![exited(0)]
    });
    let check = keyed("links", "links", &["*.txt", "sub"]);
    checked(&harness, &[("notes.md", "one")], &check);
    let second = support::git(&harness.origin, &["rev-parse", "main"]);
    push_from(&harness.origin, |at| gitlink(at, &second));
    checked(&harness, &[("notes.md", "one")], &check);
    push_from(&harness.origin, |at| link(at, "missing.txt"));
    checked(&harness, &[("notes.md", "one")], &check);
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen[0],
        (Some(PathBuf::from("greeting.txt")), false),
        "{seen:?}"
    );
    let keys: Vec<Option<String>> = check_rows(&harness)
        .into_iter()
        .map(|row| row.key)
        .collect();
    assert_eq!(keys.len(), 3);
    assert_ne!(keys[0], keys[1], "the submodule's commit is in the key");
    assert_ne!(keys[1], keys[2], "the link's target is in the key");
    assert_eq!(starts_of(&harness, "links").len(), 3);
}

fn no_verdict_why(verdict: &Verdict) -> String {
    match verdict {
        Verdict::NoVerdict { why, .. } => why.clone(),
        other => panic!("a verdict where none was wanted: {other:?}"),
    }
}

#[test]
fn a_machine_that_refuses_the_fence_gives_no_verdict_and_nothing_ran() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let harness = Harness::new();
    harness.os.refuse_sandboxes("user namespaces are off");
    let ran = Arc::new(AtomicU32::new(0));
    let counted = ran.clone();
    harness.check_does("greeting-tests", move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        vec![exited(1)]
    });
    let verdict = checked(&harness, &[("notes.txt", "one")], &greeting_keyed());
    let why = no_verdict_why(&verdict);
    assert!(why.contains("fence outside its tree"), "{why}");
    assert!(why.contains("user namespaces are off"), "{why}");
    assert_eq!(ran.load(Ordering::SeqCst), 0);
    let rows = check_rows(&harness);
    assert_eq!(rows[0].verdict, "no_verdict");
}

#[test]
fn a_fenced_job_that_systemd_could_not_set_up_gives_no_verdict_where_an_unfenced_one_fails() {
    let harness = Harness::new();
    harness.check_ends("greeting-tests", vec![exited(226)]);
    let verdict = checked(&harness, &[("notes.txt", "one")], &greeting_keyed());
    let why = no_verdict_why(&verdict);
    assert!(why.contains("fence outside its tree"), "{why}");
    assert!(why.contains("226"), "{why}");
    let unfenced = checked(
        &harness,
        &[("notes.txt", "two")],
        &run_check("greeting", "greeting-tests"),
    );
    assert!(matches!(unfenced, Verdict::Fail(_)), "{unfenced:?}");
}

#[test]
fn a_fence_that_sandbox_exec_could_not_set_up_gives_no_verdict_with_its_words() {
    for (code, said, told) in [
        (
            65,
            "sandbox-exec: syntax error: expecting ')'\n\nBacktrace:\n",
            "syntax error: expecting ')'",
        ),
        (
            71,
            "sandbox-exec: sandbox_apply: Operation not permitted\n",
            "sandbox_apply: Operation not permitted",
        ),
        (65, "bad input\n", "itself exits 65 or 71"),
    ] {
        let harness = Harness::under(os::JOB_SUPERVISOR);
        harness.check_does("greeting-tests", move |spec: &JobSpec| {
            std::fs::write(&spec.output, said).unwrap();
            vec![exited(code)]
        });
        let verdict = checked(&harness, &[("notes.txt", "one")], &greeting_keyed());
        let why = no_verdict_why(&verdict);
        assert!(why.contains("fence outside its tree"), "{why}");
        assert!(why.contains(&format!("exit {code}")), "{why}");
        assert!(why.contains("macOS's sandbox-exec"), "{why}");
        assert!(!why.contains("systemd"), "{why}");
        assert!(why.contains(told), "{why}");
        assert!(!why.contains("bad input"), "{why}");
    }
}

#[test]
fn an_exit_that_only_the_other_systems_fence_gives_is_a_failure_of_the_fenced_command() {
    for (runner, code) in [(os::JOB_SUPERVISOR, 226), (os::SERVICE_MANAGER, 65)] {
        let harness = Harness::under(runner);
        harness.check_ends("greeting-tests", vec![exited(code)]);
        let verdict = checked(&harness, &[("notes.txt", "one")], &greeting_keyed());
        assert!(matches!(verdict, Verdict::Fail(_)), "{runner}: {verdict:?}");
    }
}

#[test]
fn a_fenced_command_that_itself_exits_in_the_setup_range_gets_no_verdict_and_is_told_why() {
    let harness = Harness::new();
    harness.check_ends("greeting-tests", vec![exited(240)]);
    let verdict = checked(&harness, &[("notes.txt", "one")], &greeting_keyed());
    let why = no_verdict_why(&verdict);
    assert!(why.contains("240"), "{why}");
    assert!(
        why.contains("a fenced command that itself exits 200 to 245 gets no verdict too"),
        "{why}"
    );
    checked(&harness, &[("notes.txt", "two")], &greeting_keyed());
    assert_eq!(starts_of(&harness, "greeting-tests").len(), 2);
}

#[test]
fn a_path_a_check_sees_is_bound_read_only_and_in_the_key_as_a_path() {
    let harness = Harness::new();
    passes(&harness, "greeting-tests");
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let tool = tempfile::tempdir_in(&home).unwrap();
    let below_home = tool.path().strip_prefix(&home).unwrap().to_str().unwrap();
    let plain = greeting_keyed();
    let seeing = RunCheck {
        keyed: Some(
            Keyed::reads(["greeting.txt"])
                .unwrap()
                .sees(["/usr", &format!("~/{below_home}")])
                .unwrap(),
        ),
        ..greeting_keyed()
    };
    checked(&harness, &[("notes.txt", "one")], &plain);
    checked(&harness, &[("notes.txt", "one")], &seeing);
    let rows = check_rows(&harness);
    assert_ne!(rows[0].key, rows[1].key);
    let starts = starts_of(&harness, "greeting-tests");
    assert_eq!(starts.len(), 2);
    assert_eq!(
        starts[1].sandbox.as_ref().unwrap().read_only,
        vec![PathBuf::from("/usr"), tool.path().to_path_buf()]
    );
}

#[test]
fn a_path_a_check_sees_inside_the_checkout_gives_no_verdict_naming_it_and_nothing_ran() {
    let harness = Harness::new();
    passes(&harness, "greeting-tests");
    let inside = harness.root.join(".git");
    let check = RunCheck {
        keyed: Some(
            Keyed::reads(["greeting.txt"])
                .unwrap()
                .sees([inside.to_str().unwrap()])
                .unwrap(),
        ),
        ..greeting_keyed()
    };
    let why = no_verdict_why(&checked(&harness, &[("notes.txt", "one")], &check));
    assert!(why.contains(inside.to_str().unwrap()), "{why}");
    assert!(why.contains("lies inside the checkout"), "{why}");
    assert!(starts_of(&harness, "greeting-tests").is_empty());
}

#[test]
fn a_path_a_check_sees_that_does_not_exist_is_refused_by_name_when_built_and_when_run() {
    let refused = Keyed::reads(["greeting.txt"])
        .unwrap()
        .sees(["/no/such/wf-path"])
        .unwrap_err();
    assert!(
        refused.to_string().contains("/no/such/wf-path"),
        "{refused}"
    );
    let relative = Keyed::reads(["greeting.txt"])
        .unwrap()
        .sees(["usr"])
        .unwrap_err();
    assert!(
        matches!(relative, lane::Error::BadSeenPath { .. }),
        "{relative}"
    );
    let harness = Harness::new();
    passes(&harness, "greeting-tests");
    let keyed: Keyed =
        serde_json::from_str(r#"{"reads":["greeting.txt"],"sees":["/no/such/wf-path"]}"#).unwrap();
    let check = RunCheck {
        keyed: Some(keyed),
        ..greeting_keyed()
    };
    let why = no_verdict_why(&checked(&harness, &[("notes.txt", "one")], &check));
    assert!(why.contains("/no/such/wf-path"), "{why}");
    assert!(starts_of(&harness, "greeting-tests").is_empty());
}
