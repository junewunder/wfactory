#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;

use support::github::GitHub;
use support::{EDITED, git};
use wf::{Value, json};

const FIXED: &str = "hello reader";

fn greeter(github: &GitHub, second_run: &str, check: &str) {
    let world = github.world.at("").display().to_string();
    let metadata = json!({
        "packages": [{
            "name": "greeter",
            "manifest_path": "/made/up/Cargo.toml",
            "targets": [{"kind": ["test"], "name": "greets", "test": true, "src_path": "/made/up/tests/greets.rs"}],
        }],
        "workspace_root": "/made/up",
    });
    github.world.gate_first(&format!(
        r#"world='{world}'
if [ "$1" = metadata ]; then
  echo '{metadata}'
  exit 0
fi
if [ "$1" = test ]; then
  echo "$*" >> "$world/tested"
  greets=ok
  if ! grep -qs '{FIXED}' {EDITED}; then
    greets=FAILED
    {second_run}
  fi
  echo "test greets ... $greets"
  echo "test idles ... ok"
  exit 0
fi
if [ "$1 $2" = "xtask check" ]; then
  {check}
fi"#
    ));
}

fn a_session_with_an_uncommitted_fix_asks(github: &GitHub, messages: &[Value], then: &str) {
    let world = github.world.at("").display().to_string();
    github.sessions_ask_their_server(messages, then);
    let asks = std::fs::read_to_string(github.world.at("edit")).unwrap();
    github.world.workers_edit_by(&format!(
        r#"shows() {{
  git --no-optional-locks status --porcelain --untracked-files=all
  cat {EDITED} tests/greets.rs
  cksum < "$(git rev-parse --git-path index)"
  git rev-parse HEAD
}}
echo 'hello' > {EDITED}
git add {EDITED}
echo '{FIXED}' > {EDITED}
mkdir -p tests
cat > tests/greets.rs <<'TEST'
#[test]
fn greets() {{ assert!(greeting().contains("{FIXED}")); }}
#[test]
fn idles() {{}}
TEST
shows > '{world}/before'
{asks}
shows > '{world}/after'"#
    ));
}

fn calls(id: u32, tool: &str, arguments: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": tool, "arguments": arguments}})
}

fn new_tests(id: u32, wait_seconds: u32) -> Value {
    calls(
        id,
        "new_tests",
        &json!({"check": "test", "target": "-p greeter --test greets", "wait_seconds": wait_seconds}),
    )
}

fn answers(github: &GitHub) -> Vec<String> {
    github
        .answers_of_their_server()
        .iter()
        .map(|answer| {
            let text = answer["result"]["content"][0]["text"].as_str();
            text.unwrap_or_else(|| panic!("{answer}")).to_owned()
        })
        .collect()
}

fn assert_no_copy_is_left(github: &GitHub) {
    let copies: Vec<PathBuf> = std::fs::read_dir(github.world.at("state/unit-copies"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(copies, Vec::<PathBuf>::new());
    let trees = git(&github.world.repo(), &["worktree", "list"]);
    assert!(!trees.contains("unit-copies"), "{trees}");
}

#[test]
fn a_session_learns_which_new_test_needs_its_uncommitted_fix_while_its_full_check_reads_the_same_files()
 {
    let github = GitHub::with_a_ready_issue();
    greeter(
        &github,
        concat!(
            r#"for look in 1 2; do
      rm -f "$world/looked"
      "#,
            test_services::wait_in_sh!(until r#"[ -e "$world/looked" ]"#, "the full check to look at the files again"),
            r#"
    done
    touch "$world/proved""#
        ),
        &format!(
            r#"looks_until_proved() {{
    grep -qs '{FIXED}' {EDITED} || touch "$world/changed"
    touch "$world/looked"
    [ -e "$world/proved" ]
  }}
  {looks}
  if [ -e "$world/changed" ]; then
    echo 'the files changed under the check'
    exit 1
  fi"#,
            looks = test_services::wait_in_sh!(until "looks_until_proved", "the new tests to be proved"),
        ),
    );
    let check = |id, wait| {
        calls(
            id,
            "run_check",
            &json!({"check": "xtask_check", "wait_seconds": wait}),
        )
    };
    a_session_with_an_uncommitted_fix_asks(
        &github,
        &[check(1, 0), new_tests(2, 120), check(3, 120)],
        "",
    );
    github.works_the_issue();
    let [started, proved, checked] = &answers(&github)[..] else {
        panic!("{:?}", github.answers_of_their_server());
    };
    assert!(started.contains("is still running"), "{started}");
    assert!(
        proved.starts_with(
            "tests/greets.rs: greets: fails without the change\ntests/greets.rs: idles: passes either way\n"
        ),
        "{proved}"
    );
    assert!(!proved.contains("have changed since"), "{proved}");
    assert!(checked.contains("xtask_check passed"), "{checked}");
    let read = |name: &str| std::fs::read_to_string(github.world.at(name)).unwrap();
    assert_eq!(read("before"), read("after"));
    assert_eq!(read("tested"), "test -p greeter --test greets\n".repeat(2));
    assert_no_copy_is_left(&github);
    assert_starts_with_what_dependencies_there_are(&github);
}

fn assert_starts_with_what_dependencies_there_are(github: &GitHub) {
    let log = rusqlite::Connection::open(github.world.at("state/log.db")).unwrap();
    let told: Vec<String> = log
        .prepare("SELECT fields FROM event WHERE name = 'tree.starts_empty'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for trees in ["state/work/", "state/unit-copies/"] {
        assert!(
            told.iter()
                .any(|told| told.contains(trees) && told.contains("no compiled dependencies")),
            "a tree in {trees} was made without a look for compiled dependencies: {told:?}"
        );
    }
}

#[test]
fn a_session_that_ends_while_its_new_tests_run_takes_the_job_and_the_copy_with_it() {
    let github = GitHub::with_a_ready_issue();
    greeter(
        &github,
        r#"touch "$world/second"
    sleep 200"#,
        ":",
    );
    a_session_with_an_uncommitted_fix_asks(
        &github,
        &[new_tests(1, 0)],
        &format!(
            "second='{}'; {}",
            github.world.at("second").display(),
            test_services::wait_in_sh!(until r#"[ -e "$second" ]"#, "the second run of the new tests")
        ),
    );
    github.works_the_issue();
    let said = answers(&github);
    assert!(said[0].starts_with("still running `cargo test"), "{said:?}");
    let jobs = support::answers(github.world.usual(&["--json", "job", "list"]));
    let proofs: Vec<&Value> = jobs
        .as_array()
        .unwrap()
        .iter()
        .filter(|job| job.to_string().contains("new-tests-in-a-copy"))
        .collect();
    assert_eq!(proofs.len(), 1, "{jobs:#}");
    assert_eq!(proofs[0]["state"], "stopped", "{:#}", proofs[0]);
    assert_no_copy_is_left(&github);
}
