use std::path::PathBuf;

use lane::{
    ALL_NEEDED, AllNeededAsk, Became, DEFAULT_CHECK_WAIT, MAX_CHECK_WAIT, NeededWait,
    OperatorCheck, OwnerCheckRun, OwnerScope, RUN_CHECK_TOOL, Repo, Restart, RunAsk, SessionScope,
    TreeAsked,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::harness_tool::{Beside, HarnessTool, Place};
use super::start_job::listed_runs;
use super::{FailedRun, Followed, NEEDS_A_UNIT, Served, Server};
use crate::tool_answer::Answer;

pub(super) const TOOL: HarnessTool = HarnessTool {
    name: RUN_CHECK_TOOL,
    says: "Run a named check for the unit.",
    lanes_sessions: true,
    owners_sessions: |owners| owners.takes_units || owners.has_checks,
    waits: true,
    beside: Beside::CallsThatWait,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| match &server.session {
        Served::Lane(scope) => (!scope.ask.may_run.is_empty()).then(|| lanes_run_check_tool(scope)),
        Served::Owner(owner) if owner.taking.is_some() => Some(taking_run_check_tool(&owner.scope)),
        Served::Owner(owner) => {
            (!owner.scope.may_run.is_empty()).then(|| owners_run_check_tool(&owner.scope))
        }
    },
    call: |server, arguments| server.run_check(arguments),
};

const NO_TARGET_FOR_A_UNIT: &str = "run_check's target is for a session with no unit: a unit's checks run whole, so leave target out";
const NO_DIRECTORY_FOR_A_UNIT: &str = "run_check's directory is for a session with no unit: a unit's checks run on the unit's own work tree, so leave directory out";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunCheckArgs {
    check: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    wait_seconds: Option<u64>,
    #[serde(default)]
    restart: Option<bool>,
    #[serde(default)]
    go_on: bool,
    #[serde(default)]
    directory: Option<PathBuf>,
}

impl Server<'_> {
    fn run_check(&mut self, arguments: Value) -> Answer {
        if let Served::Owner(owner) = &self.session
            && !owner.scope.may_run.is_empty()
        {
            match self.hold() {
                Ok(None) => return self.run_owner_check(arguments),
                Ok(Some(_)) => {}
                Err(text) => return Answer::refused(text),
            }
        }
        let scope = match self.unit_scope() {
            Ok(scope) => scope,
            Err(text) => return Answer::refused(format!("run_check {text}")),
        };
        let ask = match run_ask(arguments, &scope.check_names()) {
            Ok(asked) if asked.directory.is_some() => {
                return Answer::refused(String::from(NO_DIRECTORY_FOR_A_UNIT));
            }
            Ok(asked) if asked.target.is_some() => {
                return Answer::refused(String::from(NO_TARGET_FOR_A_UNIT));
            }
            Ok(asked) => asked.run,
            Err(text) => return Answer::refused(text),
        };
        let ran = self.lending_what_it_follows(|server, followed| {
            scope.run_check(&mut server.runner(), &ask, &mut followed.unanswered)
        });
        match ran {
            Ok(run) => {
                let mut failed = None;
                let mut said = run.in_words();
                if let lane::CheckRun::Ended(finished) = &run {
                    self.session_heard_the_end_of(finished.job);
                    failed = FailedRun::of_check(finished);
                    let repo = Repo {
                        root: scope.workspace.clone(),
                        remote: self.proving.remote.clone(),
                        branch: self.proving.branch.clone(),
                        fork: None,
                        commits: lane::Commits::Wf,
                    };
                    if let Some(since) = scope.since_its_pass(&mut self.store, &repo, finished) {
                        said = format!("{}\n\n{}", said.trim_end(), since.in_words());
                    }
                }
                Answer::ok(said).with_failed(scope.workspace, failed)
            }
            Err(error) => Answer::refused(error.to_string()),
        }
    }

    fn run_owner_check(&mut self, arguments: Value) -> Answer {
        let Served::Owner(owner) = &self.session else {
            return Answer::refused(format!("run_check {NEEDS_A_UNIT}"));
        };
        let (scope, repo) = (owner.scope.clone(), owner.repo.clone());
        let takes_units = owner.taking.is_some();
        if arguments["check"] == ALL_NEEDED {
            return self.run_all_needed(arguments);
        }
        let names = scope.check_names();
        let listed: Vec<&str> = names.iter().map(String::as_str).collect();
        let Asked {
            run: ask,
            target,
            directory,
        } = match run_ask(arguments, &listed) {
            Ok(asked) => asked,
            Err(text) => return Answer::refused(text),
        };
        if takes_units && !scope.may_be_asked_for(&ask.check) {
            return Answer::refused(format!(
                "with no unit, run_check's check is one of: {}. The check {:?} {}",
                names.join(", "),
                ask.check,
                self.no_unit_words()
            ));
        }
        let (scope, tree) = match scope.in_the_tree(&self.state_dir, directory.as_deref()) {
            Ok(asked) => asked,
            Err(error) => return Answer::refused(error.to_string()),
        };
        let ran = self.lending_what_it_follows(|server, followed| {
            let Followed {
                checks, unanswered, ..
            } = followed;
            let runner = &mut server.runner();
            scope.run_check_on(runner, &ask, target.as_deref(), checks, unanswered)
        });
        match ran {
            Ok(answer) => {
                let mut failed = None;
                let mut said = answer.in_words();
                if let Some(earlier) = &answer.on_earlier_files
                    && matches!(earlier.became, Became::Stopped | Became::LeftToOthers)
                {
                    self.session_heard_the_end_of(earlier.job);
                }
                match &answer.run {
                    OwnerCheckRun::Running {
                        check, target, job, ..
                    } => {
                        let run = match target {
                            Some(target) => format!("{check} {target}"),
                            None => check.clone(),
                        };
                        self.remember_started(&run, *job);
                    }
                    OwnerCheckRun::Ended(finished) => {
                        self.session_heard_the_end_of(finished.job);
                        failed = FailedRun::of_check(finished);
                        said.push_str(&self.earlier_verdicts_words(
                            &scope,
                            &repo,
                            &tree,
                            [finished],
                        ));
                        said.push_str(&fix_there_words(&tree, finished.fix.is_some()));
                    }
                    _ => {}
                }
                Answer::ok(tree.before(&said)).with_failed(scope.checkout, failed)
            }
            Err(error) => Answer::refused(tree.before(&error.to_string())),
        }
    }

    fn run_all_needed(&mut self, arguments: Value) -> Answer {
        let (ask, directory) = match all_needed_ask(arguments) {
            Ok(ask) => ask,
            Err(text) => return Answer::refused(text),
        };
        let Served::Owner(owner) = &self.session else {
            return Answer::refused(format!("run_check {NEEDS_A_UNIT}"));
        };
        let (scope, repo) = (owner.scope.clone(), owner.repo.clone());
        let (scope, tree) = match scope.in_the_tree(&self.state_dir, directory.as_deref()) {
            Ok(asked) => asked,
            Err(error) => return Answer::refused(error.to_string()),
        };
        let ran = self.lending_what_it_follows(|server, followed| {
            let Followed {
                checks, unanswered, ..
            } = followed;
            scope.run_all_needed(&mut server.runner(), &repo, ask, checks, unanswered)
        });
        let ran = match ran {
            Ok(ran) => ran,
            Err(error) => return Answer::refused(tree.before(&error.to_string())),
        };
        if let Some(NeededWait::For(OwnerCheckRun::Running { check, job, .. })) = &ran.waits {
            self.remember_started(check, *job);
        }
        let ended = ran.ended.iter().map(|finished| finished.job);
        for job in ended.chain(ran.not_counted.iter().map(|run| run.job)) {
            self.session_heard_the_end_of(job);
        }
        let failed = ran.ended.iter().filter_map(FailedRun::of_check);
        let mut said = ran.in_words();
        said.push_str(&self.earlier_verdicts_words(&scope, &repo, &tree, &ran.ended));
        said.push_str(&fix_there_words(&tree, ran.names_a_fix()));
        Answer::ok(tree.before(&said)).with_failed(scope.checkout, failed)
    }
}

fn fix_there_words(tree: &TreeAsked, names_a_fix: bool) -> String {
    match names_a_fix && tree.in_place_of.is_some() {
        true => format!(
            "\n\nFor the fix, give start_job the directory {} too.",
            tree.tree.display()
        ),
        false => String::new(),
    }
}

fn all_needed_ask(arguments: Value) -> Result<(AllNeededAsk, Option<PathBuf>), String> {
    let shape = format!(
        "run_check with {ALL_NEEDED} takes wait_seconds, from 0 to {}, go_on, true or false, and directory, a work tree",
        MAX_CHECK_WAIT.as_secs()
    );
    let args: RunCheckArgs =
        serde_json::from_value(arguments).map_err(|error| format!("{shape}: {error}"))?;
    if args.target.is_some() {
        return Err(format!(
            "{shape}. A target is for one check: call run_check with the check's own name"
        ));
    }
    if args.restart == Some(true) {
        return Err(format!(
            "{shape}. To run a check again that passed or failed on these files, call run_check with its own name and restart"
        ));
    }
    let ask = AllNeededAsk {
        wait: crate::owner_take::waited(args.wait_seconds, &shape)?,
        go_on: args.go_on,
    };
    Ok((ask, args.directory))
}

struct Asked {
    run: RunAsk,
    target: Option<String>,
    directory: Option<PathBuf>,
}

fn run_ask(arguments: Value, names: &[&str]) -> Result<Asked, String> {
    let shape = format!(
        "run_check takes check, one of: {}; wait_seconds, from 0 to {}; and restart, true or false",
        names.join(", "),
        MAX_CHECK_WAIT.as_secs()
    );
    let args: RunCheckArgs =
        serde_json::from_value(arguments).map_err(|error| format!("{shape}: {error}"))?;
    if args.go_on {
        return Err(format!(
            "{shape}. go_on is for {ALL_NEEDED}, which only a session with no unit can ask for"
        ));
    }
    Ok(Asked {
        run: RunAsk {
            check: args.check,
            wait: crate::owner_take::waited(args.wait_seconds, &shape)?,
            restart: Restart::from(args.restart),
        },
        target: args.target,
        directory: args.directory,
    })
}

fn unit_checks_words(checks: &str) -> String {
    format!(
        "Run a named check for the unit. {checks} The first failure its output shows is answered at once, while the run goes on with no verdict yet. If still running, call run_check again with the same check to keep waiting. Another call after a verdict starts a new run, unless the check already passed on the files as they stand, for any unit or in a session with none: then nothing starts and the answer names that run. Use the returned job's output path for earlier diagnostics. The answer says whether the gate can reuse the pass. wf reads the files as the run starts and as you see it pass, so change none meanwhile. Never poll with sleep in Bash."
    )
}

fn owner_checks_words(scope: &OwnerScope) -> String {
    let runs: Vec<lane::Run> = scope
        .may_run
        .iter()
        .map(|check| lane::Run {
            name: check.name_to_ask_for(),
            ..lane::Run::from(&check.run)
        })
        .collect();
    let each_package = match packages_words(scope) {
        Some(words) => format!(" {words}"),
        None => String::new(),
    };
    let on_a_copy = match copies_words(scope) {
        Some(words) => format!(" {words}"),
        None => String::new(),
    };
    format!(
        "Checks: {}.{each_package}{on_a_copy} Each runs as a job of its own under its time limit, is stopped when this session ends unless another waits for it, and answers passed, failed or no verdict. While another session runs the check on the same files, this one waits for that run in place of a second. The first failure its output shows is answered at once, while the run goes on with no verdict yet. If still running, call run_check again with the same check to keep waiting. If the files changed since that run started, the call stops it, or leaves it to the other sessions that wait for it, and runs the check on the files as they stand; with restart false it keeps waiting. Another call after a verdict starts a new run, unless the latest pass or fail of the check on the files as they stand, uncommitted ones included and ignored ones left out, by any session or unit, is a pass: then nothing starts and the answer names that run. In place of a name, {ALL_NEEDED} runs every check the change calls for, as needed_checks lists them: one at a time, the quickest first by its earlier passes, leaving out those with a verdict on these files, and stopping at the first that does not pass. Call it again to go on, also after an edit: it reads the files anew, and stops a run that started on others. Never poll with sleep in Bash.",
        listed_runs(&runs)
    )
}

fn copies_words(scope: &OwnerScope) -> Option<String> {
    let names: Vec<String> = scope
        .may_run
        .iter()
        .filter(|check| check.runs_on_a_copy())
        .map(OperatorCheck::name_to_ask_for)
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "{} runs on a copy of the files as they are when you ask, so go on editing while it runs: no edit stops it or changes its verdict, which is about the files you asked for, and the answer names those that changed since. Only restart true stops it to check the files as they stand.",
            names.join(" or ")
        )
    })
}

fn packages_words(scope: &OwnerScope) -> Option<String> {
    let names: Vec<String> = scope
        .may_run
        .iter()
        .filter(|check| check.runs_for_each_package())
        .map(OperatorCheck::name_to_ask_for)
        .collect();
    let by_package: Vec<String> = scope
        .may_run
        .iter()
        .filter(|check| check.pass_holds_by_its_packages_files())
        .map(OperatorCheck::name_to_ask_for)
        .collect();
    let holds = match by_package.is_empty() {
        true => String::new(),
        false => format!(
            " A pass of {} also answers after an edit in other packages than its own and those it depends on, and the answer says so; restart runs it all the same.",
            by_package.join(" or ")
        ),
    };
    (!names.is_empty()).then(|| {
        format!(
            "One with a package in its name runs for one package of the workspace at a time: ask for {} with the package put in, as needed_checks names it.{holds}",
            names.join(" or ")
        )
    })
}

pub(crate) fn names_to_offer(scope: &OwnerScope) -> Option<Vec<String>> {
    let any_package = scope
        .may_run
        .iter()
        .any(OperatorCheck::runs_for_each_package);
    (!any_package).then(|| scope.check_names())
}

fn run_check_tool(description: &str, names: Option<Vec<String>>) -> Value {
    let mut check = json!({"type": "string", "description": "Which check to run"});
    if let Some(names) = names {
        check["enum"] = json!(names);
    }
    json!({
        "name": RUN_CHECK_TOOL,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "check": check,
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for the check before answering; 0 starts it and answers at once"
                },
                "restart": {
                    "type": "boolean",
                    "default": false,
                    "description": "Stop an in-flight check, or leave it to the other sessions that wait for it, and start over, for example after editing while it ran, or run a check again that already passed on these files. Leave false to keep waiting"
                }
            },
            "required": ["check"],
            "additionalProperties": false
        }
    })
}

fn lanes_run_check_tool(scope: &SessionScope) -> Value {
    let checks = &scope.ask.may_run;
    let listed: Vec<String> = checks
        .iter()
        .map(|check| {
            let builds = check
                .keyed
                .as_ref()
                .map(lane::Keyed::used_names)
                .unwrap_or_default();
            let uses = if builds.is_empty() {
                String::new()
            } else {
                format!(
                    ", using the builds {}, which are built first where missing and kept for the gate",
                    builds.join(", ")
                )
            };
            format!(
                "{}: `{}`, limit {:#}{uses}",
                check.name,
                lane::shell_join(&check.command),
                check.time_limit
            )
        })
        .collect();
    run_check_tool(
        &unit_checks_words(&format!("Checks: {}.", listed.join("; "))),
        Some(scope.check_names().into_iter().map(String::from).collect()),
    )
}

fn owners_run_check_tool(scope: &OwnerScope) -> Value {
    let names = names_to_offer(scope).map(|mut names| {
        names.push(ALL_NEEDED.to_owned());
        names
    });
    let tool = run_check_tool(
        &format!(
            "Run a named check on this checkout as it stands. {}",
            owner_checks_words(scope)
        ),
        names,
    );
    with_what_owners_add(tool, scope)
}

fn taking_run_check_tool(scope: &OwnerScope) -> Value {
    let own_checks = match scope.may_run.as_slice() {
        [] => String::new(),
        _ => format!(
            " While this session holds no unit, it runs a check on this checkout as it stands. {}",
            owner_checks_words(scope)
        ),
    };
    let tool = run_check_tool(
        &format!(
            "{}{own_checks}",
            unit_checks_words("Use the check name from the prompt after take.")
        ),
        None,
    );
    match scope.may_run.is_empty() {
        true => tool,
        false => with_what_owners_add(tool, scope),
    }
}

fn with_what_owners_add(mut tool: Value, scope: &OwnerScope) -> Value {
    let take_one: Vec<String> = scope
        .may_run
        .iter()
        .filter_map(|check| {
            let name = check.name_to_ask_for();
            if let Some(listed) = check.listed_targets() {
                let takes = listed.in_words(&scope.checkout);
                return Some(format!(
                    "{name} runs only on one, so {ALL_NEEDED} leaves it out: {takes}."
                ));
            }
            let target = check.target()?;
            Some(format!("{name} can: {}.", target.description))
        })
        .collect();
    if !take_one.is_empty() {
        tool["inputSchema"]["properties"]["target"] = json!({
            "type": "string",
            "description": format!(
                "With no unit only: run the check on this alone and get a verdict for it. {} Any other check takes none. Its pass is reused for the same target and files, and never counts for the whole check, which is still to be run. A pass of the whole check on these files answers for it only where the factory says that a target need not run tests: otherwise it runs, since that pass does not show that a test matched. Give it again to go on with a run",
                take_one.join(" ")
            )
        });
    }
    tool["inputSchema"]["properties"]["restart"] = json!({
        "type": "boolean",
        "description": "true: stop an in-flight check, or leave it to the other sessions that wait for it, and start over, or run a check again that already passed on these files. false: keep waiting for a run in flight though files changed since it started; its pass then does not count for them. Left out with no unit, a run in flight is waited for if the files are as it started on or it runs on a copy of them, and otherwise the check runs on them as they stand. Left out for a unit, it is false"
    });
    tool["inputSchema"]["properties"]["go_on"] = json!({
        "type": "boolean",
        "default": false,
        "description": format!("With check {ALL_NEEDED} only: run the checks left also after one did not pass")
    });
    tool["inputSchema"]["properties"]["directory"] = json!({
        "type": "string",
        "description": "With no unit only: the top of the work tree to check, when the change is in another work tree of this repository than this session's checkout. Give it again to go on with a run there. Any other place is refused with the ones that can be given"
    });
    tool
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use lane::{CheckTarget, EachPackage, OperatorCheck, Restart, RunCheck, Submitter};
    use serde_json::{Value, json};

    use super::super::for_tests::{every_job_runs, gate, lane_session, owner_session, serving};
    use super::super::{Served, Server};

    fn with_checks(takes_units: bool, checks: Vec<OperatorCheck>) -> Served {
        let mut session = owner_session(takes_units);
        if let Served::Owner(owner) = &mut session {
            owner.scope.may_run = checks;
        }
        session
    }

    fn suite() -> OperatorCheck {
        OperatorCheck::from(RunCheck {
            name: String::from("suite"),
            ..gate()
        })
        .on_a_target(CheckTarget {
            description: String::from("one file"),
            args: |_, target| Err(format!("{target} is no file here")),
        })
    }

    fn target_offered(server: &Server<'_>) -> Value {
        let tool = (super::TOOL.offer)(server).unwrap();
        tool["inputSchema"]["properties"]["target"].clone()
    }

    #[test]
    fn a_target_is_offered_only_where_a_check_has_a_function_for_it() {
        let os = every_job_runs();
        for takes_units in [false, true] {
            let state = tempfile::tempdir().unwrap();
            let none = with_checks(takes_units, vec![gate().into()]);
            assert_eq!(
                target_offered(&serving(none, state.path(), &os)),
                Value::Null
            );
            let one = with_checks(takes_units, vec![gate().into(), suite()]);
            let offered = target_offered(&serving(one, state.path(), &os));
            let says = offered["description"].as_str().unwrap();
            assert!(
                says.contains("suite can: one file. Any other check takes none.")
                    && !says.contains("gate can"),
                "{says}"
            );
        }
        let state = tempfile::tempdir().unwrap();
        let of_a_lane = lane_session(Submitter::Session, Vec::new());
        let server = serving(of_a_lane, state.path(), &os);
        assert_eq!(target_offered(&server), Value::Null);
    }

    #[test]
    fn a_restart_left_out_is_told_apart_from_one_that_is_false() {
        for (said, restart) in [
            (json!({"check": "gate"}), Restart::WhenFilesChanged),
            (json!({"check": "gate", "restart": false}), Restart::Never),
            (json!({"check": "gate", "restart": true}), Restart::Always),
        ] {
            assert_eq!(
                super::run_ask(said, &["gate"]).unwrap().run.restart,
                restart
            );
        }
        let os = every_job_runs();
        let mut a_lanes = lane_session(Submitter::Session, Vec::new());
        if let Served::Lane(scope) = &mut a_lanes {
            scope.ask.may_run = vec![gate()];
        }
        let an_owners = |takes_units| with_checks(takes_units, vec![gate().into()]);
        for (session, default) in [
            (a_lanes, json!(false)),
            (an_owners(false), Value::Null),
            (an_owners(true), Value::Null),
        ] {
            let state = tempfile::tempdir().unwrap();
            let tool = (super::TOOL.offer)(&serving(session, state.path(), &os)).unwrap();
            assert_eq!(
                tool["inputSchema"]["properties"]["restart"]["default"],
                default
            );
        }
    }

    #[test]
    fn a_check_for_each_package_is_offered_by_a_name_with_a_place_and_no_closed_list() {
        let os = every_job_runs();
        let each = OperatorCheck::from(RunCheck {
            name: String::from("test"),
            command: ["cargo", "test", "-p", "{package}"]
                .map(String::from)
                .to_vec(),
            ..gate()
        })
        .for_each_package(EachPackage::of_cargo())
        .unwrap();
        for takes_units in [false, true] {
            let state = tempfile::tempdir().unwrap();
            let session = with_checks(takes_units, vec![gate().into(), each.clone()]);
            let server = serving(session, state.path(), &os);
            let tool = (super::TOOL.offer)(&server).unwrap();
            assert_eq!(
                tool["inputSchema"]["properties"]["check"]["enum"],
                Value::Null
            );
            let says = tool["description"].as_str().unwrap();
            assert!(says.contains("ask for test:{package} with"), "{says}");
        }
    }

    #[test]
    fn a_pass_that_outlives_an_edit_elsewhere_is_announced_only_where_the_factory_switched_it_on() {
        let os = every_job_runs();
        for (each, is_said) in [
            (EachPackage::of_cargo(), false),
            (EachPackage::of_cargo().pass_holds_by_its_files(), true),
        ] {
            let check = OperatorCheck::from(RunCheck {
                command: vec![String::from("{package}")],
                ..gate()
            })
            .for_each_package(each)
            .unwrap();
            let state = tempfile::tempdir().unwrap();
            let server = serving(with_checks(false, vec![check]), state.path(), &os);
            let tool = (super::TOOL.offer)(&server).unwrap();
            let says = tool["description"].as_str().unwrap();
            assert_eq!(
                says.contains("also answers after an edit in other packages"),
                is_said,
                "{says}"
            );
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let ran = std::process::Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
    }

    fn fails_where_broken() -> test_services::Scripted {
        let os = test_services::Scripted::new();
        os.on_start(|spec| {
            vec![os::Observed::Ended(os::End {
                how: os::How::Exited {
                    code: i32::from(spec.dir.join("broken").exists()),
                },
                ended_at: None,
                memory_peak: None,
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            })]
        });
        os
    }

    fn hold_its_unit(server: &Server<'_>) {
        server
            .store
            .sql()
            .unwrap()
            .execute_batch(
                "INSERT INTO unit (title, state, attempt, holder, lease_until, created_at) VALUES ('a unit', 'claimed', 1, 'lane-1', 9000000000000, 0);
                 INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'session', '{}', 0);",
            )
            .unwrap();
    }

    #[test]
    fn a_failed_check_names_the_files_changed_since_its_pass_to_a_unit_and_to_an_owner() {
        let os = fails_where_broken();
        for of_a_lane in [true, false] {
            let made = tempfile::tempdir().unwrap();
            let [tree, state] = ["tree", "state"].map(|name| made.path().join(name));
            for dir in [&tree, &state] {
                std::fs::create_dir(dir).unwrap();
            }
            git(&tree, &["init", "-q", "-b", "main"]);
            git(&tree, &["commit", "-q", "--allow-empty", "-m", "first"]);
            git(&tree, &["checkout", "-q", "-b", "work"]);
            let mut session = match of_a_lane {
                true => lane_session(Submitter::Session, Vec::new()),
                false => owner_session(false),
            };
            match &mut session {
                Served::Lane(scope) => scope.workspace.clone_from(&tree),
                Served::Owner(owner) => {
                    owner.scope.checkout.clone_from(&tree);
                    owner.repo.root.clone_from(&tree);
                }
            }
            let mut server = serving(session, &state, &os);
            server.proving.branch = String::from("main");
            if of_a_lane {
                hold_its_unit(&server);
            }
            let mut runs = || {
                let answer = server
                    .answer_of("run_check", json!({"check": "gate"}), None)
                    .within_limit();
                assert!(!answer.refused, "{}", answer.text);
                answer.text
            };
            std::fs::write(tree.join("a.rs"), "one").unwrap();
            let passed = runs();
            assert!(passed.contains("the check gate passed."), "{passed}");
            std::fs::write(tree.join("a.rs"), "two").unwrap();
            git(&tree, &["add", "-A"]);
            git(&tree, &["commit", "-q", "-m", "second"]);
            std::fs::write(tree.join("broken"), "").unwrap();
            let failed = runs();
            assert!(
                failed.contains("the check gate failed: exit 1.")
                    && failed.contains("\n\nBefore this failure, gate passed at ")
                    && failed.contains("Changed between that pass and this failure: a.rs, broken."),
                "{failed}"
            );
        }
    }

    #[test]
    fn a_session_is_told_to_go_on_editing_only_for_a_check_that_runs_on_a_copy() {
        let os = every_job_runs();
        for (check, is_said) in [
            (OperatorCheck::from(gate()), false),
            (OperatorCheck::from(gate()).on_a_copy(), true),
        ] {
            let state = tempfile::tempdir().unwrap();
            let server = serving(with_checks(false, vec![check]), state.path(), &os);
            let tool = (super::TOOL.offer)(&server).unwrap();
            let says = tool["description"].as_str().unwrap();
            assert_eq!(
                says.contains("go on editing while it runs"),
                is_said,
                "{says}"
            );
        }
    }

    #[test]
    fn a_target_that_cannot_be_run_is_refused_with_the_reason_and_starts_no_job() {
        let os = every_job_runs();
        let state = tempfile::tempdir().unwrap();
        let session = with_checks(false, vec![gate().into(), suite()]);
        let mut server = serving(session, state.path(), &os);
        for (check, why) in [
            ("suite", "gone.rs is no file here"),
            ("gate", "the check gate takes no target"),
            (lane::ALL_NEEDED, "A target is for one check"),
        ] {
            let answer = server
                .answer_of(
                    "run_check",
                    json!({"check": check, "target": "gone.rs"}),
                    None,
                )
                .within_limit();
            assert!(
                answer.refused && answer.text.contains(why),
                "{}",
                answer.text
            );
        }
        assert!(os.starts().is_empty());
    }
}
