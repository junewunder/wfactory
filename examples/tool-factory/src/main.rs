mod crashing_tool;
mod fixed_check;
mod fresh_reviewer;
mod judged_plans;
mod needs_installing;
mod opened_tool;
mod wrapped_tool;

use std::process::ExitCode;

use wf::{
    Ask, Check, Checkout, Cx, Factory, JobTarget, KeepsCurrent, MustRunTests, Outcome, Run,
    RunCheck, Said, Script, SessionTool, SignedDuration, Stop, ToolFn, ToolScope, Unit, Value,
    Verdict, json,
};

pub const SERVES_TOOLS_ONLY: &str =
    "this factory exists to serve session tools to its tests, and works no unit";
pub const GROUND_RULES: &str = "Count with the factory's tools rather than by hand.";
pub const COUNT_IN: &str = "count_in";
pub const HAS_NOTES: &str = "has_notes";
pub const TESTS: &str = "tests";
pub const STACK_GATE: &str = "exec grep -q two notes.txt";
pub const NOTES: &str = "notes";
pub const NOTES_WITHOUT_JOBS: &str = "notes-without-jobs";
pub const SAYS_DONE: &str = "says_done";
pub const HOLDS_TAKES_ENV: &str = "TOOL_FACTORY_HOLDS_TAKES";
pub const WORKER_ENV: &str = "TOOL_FACTORY_WORKER";
pub const PROVES_NEW_TESTS_ENV: &str = "TOOL_FACTORY_PROVES_NEW_TESTS";
pub const PULLS_ENV: &str = "TOOL_FACTORY_PULLS";
const PULL_REQUEST_NEWS_ENV: &str = "TOOL_FACTORY_PULL_REQUEST_NEWS";
pub const MERGES_ENV: &str = "TOOL_FACTORY_MERGES";
pub const WRAPPED_TOOL_ENV: &str = "TOOL_FACTORY_WRAPPED_TOOL";
pub const CHECKS_RUN_AGAIN_ENV: &str = "TOOL_FACTORY_CHECKS_RUN_AGAIN";
pub const BUILDS_ITSELF_ENV: &str = "TOOL_FACTORY_BUILDS_ITSELF";
pub const SCRIPT_TOOLS_ENV: &str = "TOOL_FACTORY_SCRIPT_TOOLS";
pub const WAITS_FOR_GO: &str = "waits_for_go";
pub const MORE_GROUND_RULES_ENV: &str = "TOOL_FACTORY_MORE_GROUND_RULES";
pub const TELLS_HOLDINGS_ENV: &str = "TOOL_FACTORY_TELLS_HOLDINGS";
pub const TELLS_FACTS_TOO_ENV: &str = "TOOL_FACTORY_TELLS_FACTS_TOO";
pub const CHECKS_ONLY_ENV: &str = "TOOL_FACTORY_CHECKS_ONLY";
pub const RUN_TESTS: &str = "run_tests";
pub const STARTS_NOTHING: &str = "starts_nothing";
pub const FAILS_SOME: &str = "fails_some";
pub const PREPARED: &str = "prepared.txt";
pub const NOTES_ROUNDS: usize = 3;
const SHOW_TITLE: wf::Personal<bool> = wf::Personal {
    name: "show_title",
    default: false,
    help: "Include the unit title in the notes prompt.",
};

fn main() -> ExitCode {
    let factory = Factory::new("tool-factory")
        .built_from("examples/tool-factory/Cargo.toml", env!("CARGO_BIN_NAME"))
        .operator_check(has_notes());
    if std::env::var_os(CHECKS_ONLY_ENV).is_some() {
        return factory
            .tells_a_session_what_it_still_holds()
            .main(wf::revision!());
    }
    let factory = factory
        .personal(SHOW_TITLE)
        .program("unit", works_nothing)
        .program(NOTES, write_notes_naming_the_build)
        .program(NOTES_WITHOUT_JOBS, write_notes)
        .ground_rules(GROUND_RULES)
        .holds_takes_while_paused(std::env::var_os(HOLDS_TAKES_ENV).is_some())
        .tool(SessionTool {
            name: String::from("count_lines"),
            description: String::from(
                "Count the lines of one file in this unit's work tree, and name the unit",
            ),
            input_schema: json!({
                "type": "object",
                "properties": { "path": { "type": "string", "description": "A path relative to the work tree" } },
                "required": ["path"],
                "additionalProperties": false
            }),
            call: ToolFn::OnUnit(count_lines),
        })
        .tool(SessionTool {
            name: String::from("count_words"),
            description: String::from("Count the words of one file in this checkout"),
            input_schema: json!({
                "type": "object",
                "properties": { "path": { "type": "string", "description": "A path relative to the checkout" } },
                "required": ["path"],
                "additionalProperties": false
            }),
            call: ToolFn::Anywhere(count_words),
        })
        .tool(SessionTool {
            name: String::from("show_file"),
            description: String::from("Return the whole text of one file in this checkout"),
            input_schema: json!({
                "type": "object",
                "properties": { "path": { "type": "string", "description": "A path relative to the checkout" } },
                "required": ["path"],
                "additionalProperties": false
            }),
            call: ToolFn::Anywhere(show_file),
        })
        .operator_job(shell_run("count_notes", "wc -l < notes.txt", SignedDuration::from_mins(1)))
        .operator_job(shell_run("count_slowly", "sleep 30", SignedDuration::from_mins(1)))
        .operator_job(shell_run("count_too_long", "sleep 30", SignedDuration::from_secs(1)))
        .job_target(JobTarget {
            job: String::from(COUNT_IN),
            description: String::from("a file in the work tree"),
            args: file_in,
        });
    let factory = match std::env::var(WORKER_ENV) {
        Ok(command) => factory.env(WORKER_ENV, &command).worker(Script {
            command: vec![command],
        }),
        Err(_) => factory,
    };
    let factory = wrapped_tool::register(factory);
    let factory = opened_tool::register(factory);
    let factory = crashing_tool::register(factory);
    let factory = fresh_reviewer::register(factory);
    let factory = fixed_check::register(factory);
    let factory = match std::env::var(MORE_GROUND_RULES_ENV) {
        Ok(rules) => factory.ground_rules(&rules),
        Err(_) => factory,
    };
    let factory = match std::env::var(CHECKS_RUN_AGAIN_ENV).map(|times| times.parse()) {
        Ok(Ok(times)) => factory.checks_run_again(times),
        _ => factory,
    };
    let factory = match std::env::var_os(PROVES_NEW_TESTS_ENV) {
        Some(_) => proves_new_tests(factory),
        None => factory,
    };
    let factory = match std::env::var_os(BUILDS_ITSELF_ENV) {
        Some(_) => factory
            .keeps_its_build_current(KeepsCurrent {
                memory_needed: 1 << 20,
                time_limit: SignedDuration::from_mins(5),
            })
            .operator_check(shell_check(
                WAITS_FOR_GO,
                "for tenth in $(seq 500); do [ -e go ] && exit 0; sleep 0.1; done; exit 1",
            )),
        None => factory,
    };
    let factory = match std::env::var_os(TELLS_HOLDINGS_ENV) {
        Some(_) => factory.tells_a_session_what_it_still_holds(),
        None => factory,
    };
    let factory = match std::env::var_os(TELLS_FACTS_TOO_ENV) {
        Some(_) => recaps::register_after_compaction(recaps::register(
            factory.tells_a_session_what_it_still_holds(),
        )),
        None => factory,
    };
    let factory = match std::env::var_os(SCRIPT_TOOLS_ENV) {
        Some(folder) => factory.script_tools(folder),
        None => factory,
    };
    let factory = needs_installing::register(factory);
    let factory = match (std::env::var_os(PULLS_ENV), std::env::var_os(MERGES_ENV)) {
        (Some(_), Some(_)) => pulls::register_merging(
            factory,
            pulls::Merging::BySessions {
                which: pulls::Which::WithNothingInTheWay,
                if_several_methods: pulls::MergeMethod::Squash,
            },
        ),
        (Some(_), None) => pulls::register(factory),
        (None, _) => factory,
    };
    let factory = match std::env::var_os(PULL_REQUEST_NEWS_ENV) {
        Some(_) => pulls::tells_of_its_pull_request(factory),
        None => factory,
    };
    let factory = judged_plans::register(factory);
    if std::env::var_os("TOOL_NO_DESCRIPTION").is_some() {
        factory
            .tool(SessionTool {
                name: String::from("undescribed"),
                description: String::from(" "),
                input_schema: json!({ "type": "object" }),
                call: ToolFn::Anywhere(count_words),
            })
            .main(wf::revision!())
    } else {
        factory.main(wf::revision!())
    }
}

fn proves_new_tests(factory: Factory) -> Factory {
    let Ok(files) = wf::TestFiles::new(["e2e.ts"]) else {
        return factory;
    };
    let runs = |name: &str, program: &str| RunCheck {
        command: vec![program.to_owned()],
        ..shell_check(name, "")
    };
    factory
        .operator_check(runs(RUN_TESTS, "sh"))
        .operator_check(runs(STARTS_NOTHING, "no-such-program"))
        .operator_check(shell_check(FAILS_SOME, "sh fails_some.sh"))
        .job_target(JobTarget {
            job: String::from(RUN_TESTS),
            description: String::from("the script that runs the tests"),
            args: file_in,
        })
        .prepare(|made| {
            std::fs::write(made.tree.join(PREPARED), "prepared").map_err(|error| error.to_string())
        })
        .proves_new_tests()
        .test_files(files)
}

fn file_in(root: &std::path::Path, target: &str) -> Result<Vec<String>, String> {
    match root.join(target).is_file() {
        true => Ok(vec![target.to_owned()]),
        false => Err(format!("{target} is no file here")),
    }
}

fn shell_run(name: &str, script: &str, time_limit: SignedDuration) -> Run {
    Run {
        name: name.to_owned(),
        command: vec![String::from("sh"), String::from("-c"), script.to_owned()],
        time_limit,
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn works_nothing(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from(SERVES_TOOLS_ONLY),
    })
}

fn has_notes() -> RunCheck {
    shell_check(HAS_NOTES, "cat notes.txt && grep -q two notes.txt")
}

fn says_done() -> RunCheck {
    let check = shell_check(
        SAYS_DONE,
        r#"grep -q done notes.txt || { echo "notes.txt does not say done, only: $(cat notes.txt)"; exit 1; }"#,
    );
    match std::env::var(WRAPPED_TOOL_ENV) {
        Ok(tool) => RunCheck {
            command: wrapped_tool::command_around(tool),
            ..check
        },
        Err(_) => check,
    }
}

fn shell_check(name: &str, script: &str) -> RunCheck {
    RunCheck {
        name: name.to_owned(),
        command: vec![String::from("sh"), String::from("-c"), script.to_owned()],
        time_limit: SignedDuration::from_mins(1),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }
}

fn write_notes_naming_the_build(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let title = if cx.personal(SHOW_TITLE)? {
        format!("{}\n\n", unit.title)
    } else {
        String::new()
    };
    let named = std::env::var_os(BUILDS_ITSELF_ENV)
        .and_then(|_| {
            std::fs::metadata("/proc/self/exe")
                .or_else(|_| std::fs::metadata(wf::executable().map_err(std::io::Error::other)?))
                .ok()
        })
        .map(|build| format!("\n\nAsked by a build of {} bytes.", build.len()))
        .unwrap_or_default();
    let unit = Unit {
        body: format!("{title}{}{named}", unit.body),
        ..unit.clone()
    };
    write_notes(cx, &unit)
}

fn write_notes(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let gate = [Check::Run(says_done())];
    let workspace = cx.workspace()?;
    let mut feedback = String::new();
    for _ in 0..NOTES_ROUNDS {
        let ask = Ask {
            prompt: format!(
                "Write the word done into notes.txt.\n\n{}{feedback}",
                unit.body
            ),
            may_run: vec![says_done()],
            time_limit: SignedDuration::from_mins(15),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_start: match unit.kind.as_str() {
                NOTES_WITHOUT_JOBS => Vec::new(),
                _ => vec![shell_run(
                    "count_note_lines",
                    "wc -l < notes.txt",
                    SignedDuration::from_mins(1),
                )],
            },
            may_prove: Vec::new(),
            read_first: Vec::new(),
            worker: None,
            continues: None,
            silent_after: None,
            asks_once_for: Vec::new(),
        };
        let candidate = match cx.session_until_settled(&workspace, &ask, 2)? {
            Said::Done { candidate, .. } => candidate,
            Said::Cant { why, .. } => return Ok(Outcome::Cant { why }),
            Said::Needs { question, .. } => return Ok(Outcome::Needs { question }),
            Said::HandsBack { why, .. } | Said::Waits { report: why, .. } => {
                return Ok(Outcome::HandedBack { why });
            }
            Said::Silent => {
                return Ok(Outcome::HandedBack {
                    why: String::from("the session ended without submitting"),
                });
            }
            Said::Lost { how } => return Ok(Outcome::HandedBack { why: how }),
        };
        match cx.check(&workspace, &candidate, &gate)? {
            Verdict::Pass(checked) => {
                return Ok(match cx.land(&workspace, checked, &[])? {
                    Ok(landed) => Outcome::Landed(landed),
                    Err(refusal) => Outcome::HandedBack {
                        why: format!("the landing refused it: {refusal:?}"),
                    },
                });
            }
            Verdict::Fail(findings) => {
                feedback = format!("\n\nThe last try did not pass: {findings}");
            }
            Verdict::NoVerdict { check, why } => {
                return Ok(Outcome::HandedBack {
                    why: format!("{check} gave no verdict: {why}"),
                });
            }
        }
    }
    Ok(Outcome::Cant {
        why: format!("{NOTES_ROUNDS} rounds did not write done into notes.txt"),
    })
}

fn count_lines(scope: &ToolScope<'_>, arguments: &Value) -> Result<String, String> {
    let path = arguments["path"]
        .as_str()
        .ok_or("count_lines takes path, a path relative to the work tree")?;
    let text = std::fs::read_to_string(scope.workspace.join(path))
        .map_err(|error| format!("cannot read {path}: {error}"))?;
    Ok(format!(
        "{path} has {} lines, in the work tree of unit {} ({}) at attempt {}",
        text.lines().count(),
        scope.unit.id,
        scope.unit.title,
        scope.attempt
    ))
}

fn count_words(checkout: &Checkout<'_>, arguments: &Value) -> Result<String, String> {
    let path = arguments["path"]
        .as_str()
        .ok_or("count_words takes path, a path relative to the checkout")?;
    let text = std::fs::read_to_string(checkout.root.join(path))
        .map_err(|error| format!("cannot read {path}: {error}"))?;
    Ok(format!(
        "{path} has {} words, in {}",
        text.split_whitespace().count(),
        checkout.root.display()
    ))
}

fn show_file(checkout: &Checkout<'_>, arguments: &Value) -> Result<String, String> {
    let path = arguments["path"]
        .as_str()
        .ok_or("show_file takes path, a path relative to the checkout")?;
    std::fs::read_to_string(checkout.root.join(path))
        .map_err(|error| format!("cannot read {path}: {error}"))
}
