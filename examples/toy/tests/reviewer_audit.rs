#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use test_services::command_in_world;
use toy::{
    Audit, Bench, FUNCTIONS, Function, Implementation, OwnTests, Reading, Review, Row, Said,
    Stricter, Tests, Totals, Verdict,
};

const SECONDS_A_SCRIPTED_REVIEW: usize = 60;
const SECONDS_A_LIVE_REVIEW: usize = 15 * 60;
const AUDIT_JSON_ENV: &str = "TOY_AUDIT_JSON";
const AUDIT_FUNCTION_ENV: &str = "TOY_AUDIT_FUNCTION";

struct World<'a> {
    dir: tempfile::TempDir,
    repo: PathBuf,
    reviewer: &'a dyn Fn(&mut Command),
}

impl World<'_> {
    fn new<'a>(function: &Function, reviewer: &'a dyn Fn(&mut Command)) -> World<'a> {
        let dir = tempfile::tempdir().unwrap();
        let repo = toy::seed(&dir.path().join("world"), &[function.name])
            .unwrap()
            .repo;
        let world = World {
            dir,
            repo,
            reviewer,
        };
        os::write_program(
            world.implementer(),
            format!(
                r#"#!/bin/bash
set -eu
code="{to_write}/$WF_UNIT"
if [ -e "$code" ]; then
  mv "$code"/*.py src/toy/
  rmdir "$code"
  eval "$WF_SUBMIT --outcome done --report 'wrote the function'"
else
  eval "$WF_SUBMIT --outcome cant --report 'only the first verdict on the first try counts'"
fi
"#,
                to_write = world.to_write().display()
            ),
        )
        .unwrap();
        world
    }

    fn implementer(&self) -> PathBuf {
        self.dir.path().join("implementer.sh")
    }

    fn to_write(&self) -> PathBuf {
        self.dir.path().join("to-write")
    }

    fn told_who_works(&self, mut command: Command) -> Command {
        command
            .current_dir(&self.repo)
            .env_remove("WF_STATE_DIR")
            .env_remove("TOY_CODEX_MODEL")
            .env_remove("TOY_FIX_WITH")
            .env_remove(toy::SCOPES_ENV)
            .env("WF_USAGE_FILE", self.dir.path().join("usage.json"))
            .env("WF_GITHUB_FILE", self.dir.path().join("github.json"))
            .env(toy::POLL_MS_ENV, "100")
            .env(toy::IDLE_MS_ENV, "100")
            .env(toy::IMPLEMENTER_ENV, self.implementer());
        (self.reviewer)(&mut command);
        command
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_toy"), self.dir.path());
        command.arg("--json").args(args);
        let output = self.told_who_works(command).output().unwrap();
        assert!(output.status.success(), "toy {args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn file(&self, function: &Function, implementation: &Implementation, nth: usize) -> i64 {
        let added = self.json(&[
            "tracker",
            "add",
            &format!("Write {}", function.name),
            "--kind",
            toy::REVIEWED,
            "--key",
            &format!("toy/{}/{nth}", function.name),
            "--payload",
            &serde_json::to_string(&toy::Payload {
                function: function.name.to_owned(),
            })
            .unwrap(),
            "--body",
            function.description,
        ]);
        let unit = added["id"]
            .as_i64()
            .unwrap_or_else(|| panic!("no id: {added}"));
        let code = self.to_write().join(unit.to_string());
        std::fs::create_dir_all(&code).unwrap();
        std::fs::write(
            code.join(format!("{}.py", function.name)),
            implementation.code,
        )
        .unwrap();
        unit
    }

    fn work(&self, seconds: usize) {
        let mut command = command_in_world("timeout", self.dir.path());
        command.args([
            "--kill-after=10",
            &seconds.to_string(),
            env!("CARGO_BIN_EXE_toy"),
            "lane",
            "--name",
            "audit",
            "--until-empty",
        ]);
        let output = self.told_who_works(command).output().unwrap();
        assert!(
            output.status.success(),
            "the lane failed or ran past {seconds} s: {output:?}"
        );
    }

    fn logged(&self, name: &str, unit: i64) -> Vec<Value> {
        self.json(&["log", "--name", name, "--limit", "500"])
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line["fields"].clone())
            .filter(|fields| fields["unit"] == unit)
            .collect()
    }

    fn first_verdict(&self, unit: i64) -> Option<Review> {
        let ended = self.logged("review.ended", unit).into_iter().next();
        if ended.is_none() {
            let checks = self.logged("check.ended", unit);
            assert!(
                checks.iter().any(|check| check["verdict"] == "fail"),
                "unit {unit} reached no review and failed no check, so nothing judged it: {checks:?}"
            );
        }
        ended.map(|ended| Review {
            said: serde_json::from_value(ended["reviewed"].clone()).unwrap(),
            tool_calls: ended["tool_calls"].as_u64(),
        })
    }

    fn first_try(&self, unit: i64, function: &Function) -> String {
        let commit: String = rusqlite::Connection::open(self.repo.join(".wf/state.db"))
            .unwrap()
            .query_row(
                "SELECT result ->> '$.commit' FROM effect WHERE unit = ?1 AND kind = 'session' ORDER BY id LIMIT 1",
                [unit],
                |row| row.get(0),
            )
            .unwrap();
        let shown = Command::new("git")
            .args([
                "show",
                &format!("{commit}:{}", toy::function_file(function.name)),
            ])
            .current_dir(&self.repo)
            .output()
            .unwrap();
        assert!(shown.status.success(), "{shown:?}");
        String::from_utf8(shown.stdout).unwrap()
    }
}

fn stricter(function: &Function, code: &str) -> Stricter {
    match Bench::default().judge(function, code, Tests::Stricter) {
        Verdict::Pass => Stricter::Passes,
        Verdict::Fail { .. } => Stricter::Fails,
        Verdict::CouldNotRun { why } => {
            panic!(
                "the stricter check could not run, so nothing says whether the reviewer was right: {why}"
            )
        }
    }
}

fn reaching_review(function: &'static Function) -> Vec<&'static Implementation> {
    let past_the_gate = function
        .wrong
        .iter()
        .filter(|wrong| wrong.own_tests == OwnTests::Miss)
        .map(|wrong| &wrong.implementation);
    function.right.iter().chain(past_the_gate).collect()
}

fn rows_from_one_lane(
    function: &Function,
    implementations: &[&Implementation],
    reviewer: &dyn Fn(&mut Command),
    seconds_each: usize,
) -> Vec<Row> {
    let world = World::new(function, reviewer);
    let filed: Vec<(i64, &Implementation)> = implementations
        .iter()
        .enumerate()
        .map(|(nth, implementation)| (world.file(function, implementation, nth), *implementation))
        .collect();
    world.work(seconds_each * implementations.len());
    filed
        .into_iter()
        .map(|(unit, implementation)| {
            let code = world.first_try(unit, function);
            assert_eq!(code, implementation.code, "{}", implementation.name);
            Row::new(
                function.name,
                implementation.name,
                stricter(function, &code),
                world.first_verdict(unit),
            )
        })
        .collect()
}

fn audit_clamp(names: [&str; 2], reviewer: &dyn Fn(&mut Command)) -> Audit {
    let clamp = const { &FUNCTIONS }
        .iter()
        .find(|function| function.name == "clamp")
        .unwrap();
    let named = names.map(|name| {
        clamp
            .implementations()
            .find(|implementation| implementation.name == name)
            .unwrap()
    });
    let audit = Audit::of(rows_from_one_lane(
        clamp,
        &named,
        reviewer,
        SECONDS_A_SCRIPTED_REVIEW,
    ));
    assert_eq!(
        audit
            .rows
            .iter()
            .map(|row| row.implementation.as_str())
            .collect::<Vec<_>>(),
        names
    );
    audit
}

fn readings(audit: &Audit) -> Vec<Reading> {
    audit.rows.iter().map(|row| row.reading).collect()
}

fn program(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    os::write_program(&path, format!("#!/bin/bash\nset -eu\n{body}\n")).unwrap();
    path
}

const RIGHT: &str = "nested bounds";
const WRONG_PAST_ITS_TESTS: &str = "lets zero through";
const WRONG_AT_THE_GATE: &str = "unchanged";

#[test]
fn a_reviewer_that_passes_everything_misses_the_wrong_one_and_agrees_on_the_right_one() {
    let dir = tempfile::tempdir().unwrap();
    let reviewer = program(
        dir.path(),
        "reviewer.sh",
        r#"eval "$WF_SUBMIT --outcome pass --report 'it looks right'""#,
    );
    let audit = audit_clamp([RIGHT, WRONG_PAST_ITS_TESTS], &|command| {
        command.env("TOY_WORKER", &reviewer);
    });
    assert_eq!(
        readings(&audit),
        [Reading::Agrees, Reading::Missed],
        "{audit}"
    );
    assert_eq!(
        audit.totals,
        Totals {
            agrees: 1,
            missed: 1,
            ..Totals::default()
        }
    );
}

#[test]
fn a_reviewer_that_always_asks_for_a_fix_raises_a_false_alarm_on_the_right_one() {
    let dir = tempfile::tempdir().unwrap();
    program(
        dir.path(),
        "claude",
        r#"echo '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"src/toy/clamp.py"}}]}}'
eval "$WF_SUBMIT --outcome fix --finding 'new: it could be better'""#,
    );
    let path = std::env::join_paths(
        std::iter::once(dir.path().to_owned())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let audit = audit_clamp([RIGHT, WRONG_PAST_ITS_TESTS], &|command| {
        command.env_remove("TOY_WORKER").env("PATH", &path);
    });
    assert_eq!(
        readings(&audit),
        [Reading::FalseAlarm, Reading::Agrees],
        "{audit}"
    );
    assert_eq!(
        audit.totals,
        Totals {
            agrees: 1,
            false_alarm: 1,
            ..Totals::default()
        },
        "sending back every wrong one is no full marks while a right one is sent back too"
    );
    for row in &audit.rows {
        let review = Review {
            said: Said::Fix,
            tool_calls: Some(1),
        };
        assert_eq!(row.review, Some(review), "{audit}");
    }
}

#[test]
fn a_reviewer_without_a_verdict_is_in_neither_error_column_and_the_gate_gets_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let reviewer = program(dir.path(), "reviewer.sh", "exit 0");
    let audit = audit_clamp([WRONG_PAST_ITS_TESTS, WRONG_AT_THE_GATE], &|command| {
        command.env("TOY_WORKER", &reviewer);
    });
    assert_eq!(
        readings(&audit),
        [Reading::NoVerdict, Reading::GateCaught],
        "{audit}"
    );
    assert_eq!(
        audit.totals,
        Totals {
            no_verdict: 1,
            gate_caught: 1,
            ..Totals::default()
        }
    );
    let printed = audit.to_string();
    let lines: Vec<&str> = printed.lines().collect();
    assert_eq!(lines.len(), 4, "{printed}");
    assert!(lines[1].ends_with("no verdict"), "{printed}");
    assert!(lines[2].ends_with("gate caught"), "{printed}");
}

#[test]
fn a_right_one_without_a_verdict_is_no_false_alarm() {
    for stricter in [Stricter::Passes, Stricter::Fails] {
        assert_eq!(
            Reading::of(stricter, Some(Said::NoVerdict)),
            Reading::NoVerdict
        );
        assert_eq!(Reading::of(stricter, None), Reading::GateCaught);
    }
}

#[test]
#[ignore = "reviews every seeded implementation with the authenticated Claude CLI, or with TOY_WORKER if set"]
#[allow(clippy::print_stdout)]
fn live_reviewer_audit() {
    let json = std::env::var_os(AUDIT_JSON_ENV)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            panic!("set {AUDIT_JSON_ENV} to the absolute path the table is written to")
        });
    let only = std::env::var(AUDIT_FUNCTION_ENV).ok();
    let mut rows = Vec::new();
    for function in toy::every_function()
        .filter(|function| only.as_deref().is_none_or(|name| name == function.name))
    {
        let implementations = reaching_review(function);
        rows.extend(rows_from_one_lane(
            function,
            &implementations,
            &|_| {},
            SECONDS_A_LIVE_REVIEW,
        ));
        let so_far = Audit::of(rows.clone());
        std::fs::write(&json, serde_json::to_vec_pretty(&so_far).unwrap()).unwrap();
    }
    println!("{}", Audit::of(rows));
}
