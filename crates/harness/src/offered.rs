mod opened;

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Deserialize;
use wf::anyhow::{self, Context};
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, WhatRan,
};
use wf::report::shell::{Placed, Variables, is_complete, pipelines, placed, words_that_run};
use wf::{Hand, JobTarget, SignedDuration};

use self::opened::Opened;
use crate::{cargo_jobs, check, chosen_tests, test_target};

const CANNOT_WAIT: &str = "A heavy command in this call cannot wait for memory in the shell.";
pub const LONGEST_LOOK: SignedDuration = SignedDuration::from_secs(50);
const ROOM_WAIT: &str = "8h";
const FOR_GIT_AND_CARGO: u64 = 20;
const _: () = assert!(
    LONGEST_LOOK.unsigned_abs().as_secs() >= os::SQLITE_BUSY_FOR.as_secs() + FOR_GIT_AND_CARGO,
    "raise LONGEST_LOOK: the look waits for a locked database, then runs git and cargo metadata, and a look over its limit lets the command run in the shell"
);

pub fn guard() -> Guard {
    Guard {
        name: String::from("offered"),
        stops: Pattern::Where(may_be_offered),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(CANNOT_WAIT),
            instead: format!(
                "Call {} or {} with the check or job that runs this same command.",
                lane::RUN_CHECK_TOOL,
                lane::START_JOB_TOOL
            ),
        },
        examples: Examples {
            stopped: [
                "cargo xtask check",
                "cargo xtask quick",
                " cargo build  --workspace --all-targets\n",
                "cargo test",
                "cargo test  -p lane --test   pull_request_lands",
                "cargo test -p lane --lib",
                "cargo test -p lane --test pull_request_lands 2>&1 | tail",
                "cargo test\n-p lane --test pull_request_lands",
                "cargo test -p lane --test check_runs -p tracker --test news",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "",
                "cargo",
                "cargo build",
                "cargo fmt --all",
                "cargo test -p lane",
                "cargo test -p lane one_test",
                "cargo test -p lane --test pull_request_lands one_test",
                "cargo test -p lane --test pull_request_lands -- one_test",
                "cargo test -p lane --test pull_request_lands one_test | tail",
                "cargo test -p lane --test pull_request_lands | grep 'a",
                "ssh host cargo xtask check",
                "git commit -m 'Run cargo xtask check'",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(what_the_session_was_offered),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(says_what_was_offered)),
        at_git: None,
    }
}

fn may_be_offered(asked: &Asked<'_>) -> bool {
    any_may_be_offered(&typed(asked))
}

fn any_may_be_offered(commands: &[Placed]) -> bool {
    let jobs = cargo_jobs();
    let whole: Vec<Vec<String>> = [check().command, chosen_tests::but_tests().command]
        .iter()
        .chain(jobs.iter().map(|job| &job.command))
        .map(|command| words_that_run(command))
        .collect();
    let takes = test_target::job_target();
    let with_a_target: Vec<Vec<String>> = jobs
        .iter()
        .filter(|job| job.name == takes.job)
        .map(|job| words_that_run(&job.command))
        .collect();
    commands.iter().any(|command| {
        whole.contains(&command.words)
            || with_a_target.iter().any(|job| {
                command
                    .words
                    .strip_prefix(job.as_slice())
                    .is_some_and(test_target::has_the_form_of_targets)
            })
    })
}

fn typed(asked: &Asked<'_>) -> Vec<Placed> {
    asked
        .command()
        .map_or_else(Vec::new, |command| typed_in(command, &asked.event().folder))
}

fn typed_in(command: &str, folder: &Path) -> Vec<Placed> {
    if !is_complete(command) {
        return Vec::new();
    }
    let home = std::env::home_dir().map(|home| (String::from("HOME"), home.display().to_string()));
    let variables: Variables = home.into_iter().collect();
    placed(&pipelines(command), folder, variables)
}

fn what_the_session_was_offered(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    Ok(
        offered_in_its_place(asked, hand)?.map(|(instead, call)| Found {
            answer: Answer::Refuse,
            advice: Advice {
                reason: String::from(instead.covers.why_not_in_the_shell()),
                instead: format!(
                    "Nothing of this call has run. {}",
                    instead.in_its_place(&call)
                ),
            },
        }),
    )
}

fn says_what_was_offered(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    Ok(
        offered_in_its_place(asked, hand)?.map(|(instead, call)| WhatRan {
            happened: String::from(instead.covers.why_not_in_the_shell()),
            undo: String::from(
                "If it still runs, stop it and start it again as next time. If it has ended, there is nothing to undo.",
            ),
            next_time: instead.in_its_place(&call),
        }),
    )
}

fn offered_in_its_place(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<(Instead, String)>> {
    let Ok(root) = hand.root() else {
        return Ok(None);
    };
    let takes = test_target::job_target();
    let commands = typed(asked);
    let found = if let Some(step) = asked.event().step {
        let Some(session) = session(hand.state_dir(), step.effect)? else {
            return Ok(None);
        };
        first_offered(&session.offered, &commands, &takes, root)
            .map(|instead| (instead, Call::Tool))
    } else if std::env::var_os(lane::WF_UNIT).is_some() {
        None
    } else {
        let opened = Opened::by(asked.event(), hand, root)?;
        commands
            .iter()
            .find_map(|command| opened.instead(command, &takes))
    };
    found
        .map(|(instead, call)| {
            let call = call.in_words(&instead, hand.state_dir())?;
            Ok((instead, call))
        })
        .transpose()
}

fn first_offered(
    offered: &Offered,
    commands: &[Placed],
    takes: &JobTarget,
    root: &Path,
) -> Option<Instead> {
    commands
        .iter()
        .filter(|command| is_in_the_tree(command, root))
        .find_map(|command| instead(offered, &command.words, takes, root))
}

fn is_in_the_tree(command: &Placed, tree: &Path) -> bool {
    let resolved = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let tree_resolved = resolved(tree);
    command.runs_within(tree)
        && command.folder.as_deref().is_some_and(|folder| {
            !resolved(folder)
                .ancestors()
                .take_while(|above| *above != tree_resolved)
                .any(|above| above.join(".git").exists())
        })
}

#[derive(Debug, Deserialize)]
struct Offered {
    #[serde(default)]
    may_run: Vec<Named>,
    #[serde(default)]
    may_start: Vec<Named>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Named {
    name: String,
    command: Vec<String>,
    #[serde(default)]
    memory_max: Option<u64>,
    #[serde(default)]
    memory_needed: Option<u64>,
    #[serde(default)]
    slots: Vec<String>,
}

impl From<&lane::Run> for Named {
    fn from(run: &lane::Run) -> Named {
        Named {
            name: run.name.clone(),
            command: run.command.clone(),
            memory_max: run.memory_max,
            memory_needed: run.memory_needed,
            slots: run.slots.clone(),
        }
    }
}

pub struct Session {
    offered: Offered,
}

#[derive(Debug, PartialEq, Eq)]
struct Instead {
    tool: &'static str,
    runs: Named,
    target: Target,
    covers: Covers,
}

#[derive(Debug, PartialEq, Eq)]
enum Target {
    None,
    ToChoose(String),
    Typed(String),
}

#[derive(Debug, PartialEq, Eq)]
enum Covers {
    TheSame,
    AllButTheTests,
}

enum Call {
    Tool,
    ShellWithNoServer { tree: PathBuf },
    ShellWhileItHoldsAUnit { tree: PathBuf },
}

impl Call {
    fn in_words(&self, instead: &Instead, state_dir: &Path) -> anyhow::Result<String> {
        let tool = instead.tool;
        Ok(match self {
            Call::Tool => {
                let field = if tool == lane::RUN_CHECK_TOOL {
                    "check"
                } else {
                    "name"
                };
                let target = match &instead.target {
                    Target::None => String::new(),
                    Target::ToChoose(target) | Target::Typed(target) => {
                        format!(" and target {target}")
                    }
                };
                format!(
                    "call {tool} ({}) with {field} {}{target}",
                    lane::served_name(tool),
                    instead.runs.name
                )
            }
            Call::ShellWithNoServer { tree } => format!(
                "since this session's tool server is not running, {}",
                instead.in_the_shell(tree, state_dir)?
            ),
            Call::ShellWhileItHoldsAUnit { tree } => format!(
                "since {tool} works in the tree of the unit this session holds, {}",
                instead.in_the_shell(tree, state_dir)?
            ),
        })
    }
}

impl Instead {
    fn in_the_shell(&self, tree: &Path, state_dir: &Path) -> anyhow::Result<String> {
        let Named {
            command,
            memory_max,
            memory_needed,
            slots,
            ..
        } = &self.runs;
        let factory = [
            os::executable()?.display().to_string(),
            String::from("--state-dir"),
            std::path::absolute(state_dir)?.display().to_string(),
            String::from("job"),
        ];
        let mut start = factory.to_vec();
        start.extend(["start", "--wait", ROOM_WAIT, "--dir"].map(String::from));
        start.push(tree.display().to_string());
        for (flag, size) in [
            ("--memory-max", memory_max),
            ("--memory-needed", memory_needed),
        ] {
            start.extend(
                size.iter()
                    .flat_map(|size| [flag.to_owned(), size.to_string()]),
            );
        }
        start.extend(
            slots
                .iter()
                .flat_map(|slot| [String::from("--slot"), slot.clone()]),
        );
        start.push(String::from("--"));
        start.extend(command.iter().cloned());
        if let Target::Typed(target) = &self.target {
            start.extend(target.split_whitespace().map(String::from));
        }
        Ok(format!(
            "run `{}` in the background, and follow the job it prints with `{} wait ID`",
            lane::shell_join(&start),
            lane::shell_join(&factory)
        ))
    }

    fn in_its_place(&self, call: &str) -> String {
        match self.covers {
            Covers::TheSame => format!("Instead, {call}, which runs this same command."),
            Covers::AllButTheTests => format!(
                "For the lints and Clippy, {call}. Run the tests your change can break with start_job, and name them with {}.",
                chosen_tests::TOOL
            ),
        }
    }
}

impl Covers {
    fn why_not_in_the_shell(&self) -> &'static str {
        match self {
            Covers::TheSame => CANNOT_WAIT,
            Covers::AllButTheTests => {
                "This unit is handed over after the tests you choose, and the whole check runs only at the merge."
            }
        }
    }
}

fn state(state_dir: &Path) -> anyhow::Result<Connection> {
    let mut state = Connection::open_with_flags(
        state_dir.join(wf::DATABASE_FILE),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    state.busy_handler(Some(os::retry_while_busy))?;
    Ok(state)
}

pub fn session(state_dir: &Path, effect: i64) -> anyhow::Result<Option<Session>> {
    let found = state(state_dir)?
        .query_row(
            "SELECT input FROM effect WHERE id = ?1 AND kind = 'session'",
            [effect],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    let Some(input) = found else {
        return Ok(None);
    };
    Ok(Some(Session {
        offered: serde_json::from_str(&input)
            .with_context(|| format!("cannot read what effect {effect} offered its session"))?,
    }))
}

fn instead(offered: &Offered, typed: &[String], takes: &JobTarget, root: &Path) -> Option<Instead> {
    let runs = |run: &Named| words_that_run(&run.command) == typed;
    let whole = |tool, run: &Named| Instead {
        tool,
        runs: run.clone(),
        target: Target::None,
        covers: Covers::TheSame,
    };
    if words_that_run(&check().command) == typed
        && let Some(but_tests) = offered
            .may_run
            .iter()
            .find(|check| check.name == chosen_tests::BUT_TESTS)
    {
        return Some(Instead {
            covers: Covers::AllButTheTests,
            ..whole(lane::RUN_CHECK_TOOL, but_tests)
        });
    }
    if let Some(check) = offered.may_run.iter().find(|check| runs(check)) {
        return Some(whole(lane::RUN_CHECK_TOOL, check));
    }
    let takes_a_target = |job: &&Named| job.name == takes.job;
    if let Some(job) = offered.may_start.iter().find(|job| runs(job)) {
        return Some(Instead {
            target: if takes_a_target(&job) {
                Target::ToChoose(takes.description.clone())
            } else {
                Target::None
            },
            ..whole(lane::START_JOB_TOOL, job)
        });
    }
    let job = offered.may_start.iter().find(takes_a_target)?;
    let target = typed
        .strip_prefix(words_that_run(&job.command).as_slice())?
        .join(" ");
    let target = test_target::as_the_job_takes_them(root, &target).ok()?;
    Some(Instead {
        target: Target::Typed(target),
        ..whole(lane::START_JOB_TOOL, job)
    })
}

#[cfg(test)]
mod tests {
    use wf::json;

    use super::*;

    const TYPED: &str = "cargo test -p lane --test pull_request_lands";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Shape {
        Refused,
        RunsAndIsCounted,
        RunsUncounted,
    }

    const SHAPES: [(&str, Shape); 35] = [
        ("{}", Shape::Refused),
        ("{} 2>&1 | tail -20", Shape::Refused),
        ("{} > out.log 2>&1", Shape::Refused),
        ("timeout 600 {}", Shape::Refused),
        ("timeout -k 5 10m {} | tail", Shape::Refused),
        ("timeout -s KILL 600 {}", Shape::Refused),
        ("timeout --signal KILL 600 {} 2>&1 | tail", Shape::Refused),
        ("RUST_BACKTRACE=1 {}", Shape::Refused),
        ("env RUST_BACKTRACE=1 {}", Shape::Refused),
        ("cd <tree> && {}", Shape::Refused),
        ("cd <tree>/crates/lane && {}", Shape::Refused),
        ("cd crates && {}", Shape::Refused),
        ("(cd /tmp && ls); {}", Shape::Refused),
        (
            "cd <tree> && RUST_LOG=debug timeout 9m {} 2>&1 | tail -n 5",
            Shape::Refused,
        ),
        ("{}; echo $?", Shape::Refused),
        ("{} && git status", Shape::Refused),
        ("cargo fmt --all && {}", Shape::Refused),
        ("if ! {}; then echo failed; fi", Shape::Refused),
        ("said=$({} 2>&1); echo \"$said\"", Shape::Refused),
        ("bash -c '{} | tail'", Shape::Refused),
        ("{} one_test", Shape::RunsAndIsCounted),
        ("{} -- one_test 2>&1 | tail", Shape::RunsAndIsCounted),
        ("timeout 600 {} one_test", Shape::RunsAndIsCounted),
        ("{} | grep 'left open", Shape::RunsAndIsCounted),
        ("git commit -m 'Run {}'", Shape::RunsUncounted),
        ("git commit -m \"Run it\n\n{}\n\"", Shape::RunsUncounted),
        (
            "git commit -F - <<'EOF'\nRun it\n\n{}\nEOF",
            Shape::RunsUncounted,
        ),
        ("grep -rn '{}' docs", Shape::RunsUncounted),
        ("rg \"; {}\" docs | head", Shape::RunsUncounted),
        ("cd /tmp && {}", Shape::RunsUncounted),
        ("cd <tree>/.. && {}", Shape::RunsUncounted),
        ("cd \"$(mktemp -d)\" && {}", Shape::RunsUncounted),
        ("env -C /tmp {}", Shape::RunsUncounted),
        ("ssh host {}", Shape::RunsUncounted),
        ("ssh host 'cd /w && {}'", Shape::RunsUncounted),
    ];

    fn typed_as(shape: &str, tree: &Path) -> String {
        shape
            .replace("{}", TYPED)
            .replace("<tree>", &tree.display().to_string())
    }

    fn counted_by_friction() -> Vec<bool> {
        const FIRST_EFFECT: i64 = 7;
        let tree = Path::new("/made-up/tree");
        let state = tempfile::tempdir().unwrap();
        wf::add_unit(state.path(), "Fix the login", "", "issue").unwrap();
        let store = Connection::open(state.path().join(wf::DATABASE_FILE)).unwrap();
        let (layer, guard) = logdb::open(
            &wf::log_path(state.path()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        test_log::captured_by(layer, || {
            for (effect, (shape, _)) in (FIRST_EFFECT..).zip(SHAPES) {
                let asked = json!({
                    "prompt": "Fix it.",
                    "time_limit": "PT1H",
                    "memory_max": null,
                    "may_run": [],
                    "may_start": [{
                        "name": effect.to_string(),
                        "command": ["cargo", "test"],
                        "time_limit": "PT30M",
                        "memory_max": null,
                    }],
                });
                store
                    .execute(
                        "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 2, ?1, 'session', ?2, 0)",
                        rusqlite::params![effect, asked.to_string()],
                    )
                    .unwrap();
                let called = json!({"type": "assistant", "message": {"content": [{
                    "type": "tool_use",
                    "name": "Bash",
                    "input": {"command": typed_as(shape, tree)},
                }]}});
                lane::log_session_ended(&lane::SessionEnded {
                    unit: tracker::UnitId(1),
                    attempt: 2,
                    effect,
                    job: jobs::JobId(effect),
                    workspace: tree,
                    submit_command: &[],
                    said: &lane::Said::Silent,
                    transcript: &lane::parse_stream_json(&called.to_string()),
                });
            }
        });
        drop(guard);
        let calls = mining::StateLog::open(state.path())
            .unwrap()
            .calls(None, &[])
            .unwrap();
        let found = mining::friction(&calls);
        assert_eq!(found.coverage.sessions_judged, SHAPES.len(), "{found:#?}");
        (FIRST_EFFECT..)
            .zip(SHAPES)
            .map(|(effect, _)| {
                found
                    .offered_commands
                    .iter()
                    .find(|used| used.name == effect.to_string())
                    .unwrap()
                    .shell_calls
                    > 0
            })
            .collect()
    }

    #[test]
    fn each_shape_a_command_is_refused_in_is_counted_by_friction_too() {
        let tree = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let offered: Offered = serde_json::from_value(json!({
            "may_start": [{"name": "test", "command": ["cargo", "test"]}],
        }))
        .unwrap();
        for ((shape, wanted), counted) in SHAPES.into_iter().zip(counted_by_friction()) {
            let commands = typed_in(&typed_as(shape, &tree), &tree);
            let said = Some(&commands)
                .filter(|commands| any_may_be_offered(commands))
                .and_then(|commands| {
                    first_offered(&offered, commands, &test_target::job_target(), &tree)
                })
                .map(|instead| {
                    let call = Call::Tool.in_words(&instead, Path::new("/state")).unwrap();
                    instead.in_its_place(&call)
                });
            assert_eq!(
                said.is_some(),
                wanted == Shape::Refused,
                "{shape}: {said:?}"
            );
            assert!(
                said.is_none_or(|said| said
                    .contains("with name test and target -p lane --test pull_request_lands,")),
                "{shape}"
            );
            assert_eq!(counted, wanted != Shape::RunsUncounted, "{shape}");
        }
    }

    fn refused(offered: wf::Value, command: &str) -> Option<String> {
        let offered: Offered = serde_json::from_value(offered).unwrap();
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        placed(&pipelines(command), here, Variables::new())
            .iter()
            .find_map(|command| instead(&offered, &command.words, &test_target::job_target(), here))
            .map(|instead| {
                let call = Call::Tool.in_words(&instead, Path::new("/state")).unwrap();
                instead.in_its_place(&call)
            })
    }

    #[test]
    fn a_command_this_factory_offers_is_refused_with_the_call_that_runs_it() {
        let offered = || json!({"may_run": [check()], "may_start": cargo_jobs()});
        for (command, call) in [
            (
                "cargo xtask check",
                "run_check (mcp__wf__run_check) with check xtask_check,",
            ),
            (
                " cargo build  --workspace --all-targets\n",
                "start_job (mcp__wf__start_job) with name build,",
            ),
            (
                "cargo test  -p lane --test   pull_request_lands",
                "with name test and target -p lane --test pull_request_lands,",
            ),
            (
                "cargo test -p harness --test offered",
                "with name test and target -p wfactory --test offered,",
            ),
            (
                "cargo test -p lane --test check_runs --test build",
                "with name test and target -p lane --test check_runs -p lane --test build,",
            ),
            (
                "cargo test -p lane --test check_runs -p tracker --test news",
                "with name test and target -p lane --test check_runs -p tracker --test news,",
            ),
            (
                "cargo test",
                "with name test and target one Cargo target in this workspace, as -p PACKAGE",
            ),
        ] {
            let said = refused(offered(), command).unwrap_or_default();
            assert!(said.contains(call), "{command:?} gives {said:?}");
        }
        for command in [
            "",
            "cargo",
            "cargo build",
            "cargo test -p lane",
            "cargo test -p lane --test pull_request_lands one_test",
            "cargo test -p lane --test pull_request_lands -- one_test",
            "cargo test -p nope --lib",
            "cargo test -p lane --lib -p tracker --test news",
        ] {
            assert_eq!(refused(offered(), command), None, "{command:?}");
        }
    }

    #[test]
    fn a_unit_checked_by_chosen_tests_is_not_let_run_the_whole_check_in_the_shell() {
        let offered = json!({"may_run": [chosen_tests::but_tests()], "may_start": cargo_jobs()});
        let said = refused(offered.clone(), "cargo xtask check").unwrap_or_default();
        assert!(
            said.contains("with check xtask_check_but_tests") && said.contains(chosen_tests::TOOL),
            "{said:?}"
        );
        let same = refused(offered, "cargo xtask quick").unwrap_or_default();
        assert!(same.contains("runs this same command"), "{same:?}");
    }
}
