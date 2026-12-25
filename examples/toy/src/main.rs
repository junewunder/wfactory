use std::process::ExitCode;

use wf::hook::{Answer, Event, Handler, Moment};
use wf::{
    Ask, Build, Candidate, Check, ClaudeCode, Codex, Cx, Factory, Findings, Hand, Judged, Keeps,
    Keyed, MayChange, Measured, NewUnit, On, Outcome, PreviousRefusal, QuestionRef, Rebase,
    Refusal, ReviewAsk, Reviewed, Run, RunCheck, Said, Scope, Script, SignedDuration, Standing,
    Stands, Stop, Unit, Verdict, Wait, WorkerChoice, Workspace,
};

const LANDING_TESTS_ENV: &str = "TOY_LANDING_TESTS";

fn main() -> ExitCode {
    let factory = Factory::new("toy")
        .env(LANDING_TESTS_ENV, &landing_tests_bin())
        .built_from(toy::MANIFEST, env!("CARGO_BIN_NAME"))
        .requires("python3")
        .program("unit", solve)
        .program(toy::REVIEWED, solve_reviewed)
        .program(toy::GATED_BY_TESTS, solve_gated_by_tests)
        .program(toy::SHARED_CHANGE, change_shared_code)
        .program(toy::WAITS, wait_for_the_owner)
        .program(toy::ADDS_A_CHECK, add_a_check)
        .program(toy::STARTS, start_a_job_and_wait)
        .program(toy::SESSION_STARTS, a_session_starts_a_job)
        .program("suite", run_the_suite)
        .program(toy::MEASURING, measure_the_tip)
        .program(toy::WHOLE, write_every_function)
        .program(toy::BUILT, check_with_a_build)
        .program(toy::UNDOES, take_a_change_out)
        .undoes_with(toy::UNDOES)
        .program(toy::UPDATES, move_to_a_newer_wf)
        .updates_with(toy::UPDATES)
        .every(
            toy::FILE_UNWRITTEN,
            SignedDuration::from_secs(30),
            toy::file_unwritten,
        );
    let factory = cost::register(factory);
    let factory = mining::register(factory);
    let factory = match std::env::var(toy::SCOPES_ENV) {
        Ok(on) => match with_scopes(factory) {
            Ok(scoped) => scoped.env(toy::SCOPES_ENV, &on),
            Err(why) => return scopes_refused(&why),
        },
        Err(_) => factory,
    };
    let factory = match Implementer::chosen() {
        Implementer::Default => factory,
        Implementer::Codex { model } => factory
            .named_worker(IMPLEMENTER, with_hooks_if_asked(Codex::new(&model)))
            .on_hook(toy::GREETS, Handler::WithoutStore(greets))
            .env("TOY_CODEX_MODEL", &model),
        Implementer::Scripted { command } => {
            factory.env(toy::IMPLEMENTER_ENV, &command).named_worker(
                IMPLEMENTER,
                Script {
                    command: vec![command],
                },
            )
        }
    };
    let factory = if let Ok(command) = std::env::var(toy::REQUIRES_ENV) {
        factory.requires(&command).env(toy::REQUIRES_ENV, &command)
    } else {
        factory
    };
    let factory = if let Ok(dir) = std::env::var(toy::BACKUPS_ENV) {
        factory
            .backs_up_every(SignedDuration::from_hours(24), &dir, 2)
            .env(toy::BACKUPS_ENV, &dir)
    } else {
        factory
    };
    let factory = if let Ok(path) = std::env::var(toy::KEEPER_PATH_ENV) {
        factory.env("PATH", &path).env(toy::KEEPER_PATH_ENV, &path)
    } else {
        factory
    };
    let factory = match std::env::var(toy::POLL_MS_ENV).map(|ms| ms.parse()) {
        Ok(Ok(ms)) => factory
            .looks_at_jobs_every(SignedDuration::from_millis(ms))
            .env(toy::POLL_MS_ENV, &ms.to_string()),
        _ => factory,
    };
    let factory = match std::env::var(toy::IDLE_MS_ENV).map(|ms| ms.parse()) {
        Ok(Ok(ms)) => factory
            .looks_for_work_every(SignedDuration::from_millis(ms))
            .env(toy::IDLE_MS_ENV, &ms.to_string()),
        _ => factory,
    };
    let factory = if let Ok(worker) = std::env::var("TOY_FIX_WITH") {
        factory.env("TOY_FIX_WITH", &worker)
    } else {
        factory
    };
    match std::env::var("TOY_WORKER") {
        Ok(command) => factory.env("TOY_WORKER", &command).worker(Script {
            command: vec![command],
        }),
        Err(_) => factory.worker(ClaudeCode::new("haiku")),
    }
    .main(wf::revision!())
}

const IMPLEMENTER: &str = "implementer";

fn with_hooks_if_asked(codex: Codex) -> Codex {
    match std::env::var_os(toy::CODEX_HOOKS_ENV) {
        Some(_) => codex.runs_the_factorys_hooks(),
        None => codex,
    }
}

fn greets(event: &Event, _: &Hand<'_, ()>) -> wf::anyhow::Result<Answer> {
    Ok(match event.moment {
        Moment::SessionStarts(_) => Answer::ForAgent(String::from("The toy greets this session.")),
        _ => Answer::Nothing,
    })
}

enum Implementer {
    Default,
    Codex { model: String },
    Scripted { command: String },
}

impl Implementer {
    fn chosen() -> Implementer {
        if let Ok(command) = std::env::var(toy::IMPLEMENTER_ENV) {
            Implementer::Scripted { command }
        } else if let Ok(model) = std::env::var("TOY_CODEX_MODEL") {
            Implementer::Codex { model }
        } else {
            Implementer::Default
        }
    }

    fn of(review: Review) -> Implementer {
        match review {
            Review::No => Implementer::Default,
            Review::AfterTheGate => Implementer::chosen(),
        }
    }

    fn worker(&self) -> Option<WorkerChoice> {
        match self {
            Implementer::Default => None,
            Implementer::Codex { .. } | Implementer::Scripted { .. } => {
                Some(WorkerChoice::named(IMPLEMENTER))
            }
        }
    }

    fn hands_fixes_to_claude(&self) -> bool {
        matches!(self, Implementer::Codex { .. })
            && std::env::var("TOY_FIX_WITH").as_deref() == Ok("claude")
    }
}

fn check(name: &str, command: &str) -> RunCheck {
    RunCheck {
        name: name.to_owned(),
        command: command.split(' ').map(String::from).collect(),
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
    }
}

#[allow(clippy::print_stderr)]
fn scopes_refused(why: &str) -> ExitCode {
    eprintln!("error: the toy's scopes: {why}");
    ExitCode::FAILURE
}

fn with_scopes(factory: Factory) -> Result<Factory, String> {
    let compiles = RunCheck {
        command: toy::compiles_command(),
        ..check(toy::COMPILES_CHECK, "")
    };
    let mut factory = factory
        .scope(
            Scope::shared(toy::SHARED_PATTERNS)
                .map_err(|error| error.to_string())?
                .check(compiles),
        )
        .scope_of(toy::scope_of);
    for function in toy::every_function() {
        let scope = Scope::new(function.name, [toy::function_file(function.name)])
            .map_err(|error| error.to_string())?
            .check(written_tests_of(function.name));
        factory = factory.scope(scope);
    }
    Ok(factory)
}

fn written_tests_of(name: &str) -> RunCheck {
    RunCheck {
        command: vec![landing_tests_bin(), name.to_owned()],
        ..check(&format!("{name} tests if written"), "")
    }
}

fn landing_tests_bin() -> String {
    if let Ok(bin) = std::env::var(LANDING_TESTS_ENV) {
        return bin;
    }
    wf::executable()
        .map(|exe| exe.with_file_name(toy::LANDING_TESTS_BIN))
        .map(|bin| bin.to_string_lossy().into_owned())
        .unwrap_or_else(|_| String::from(toy::LANDING_TESTS_BIN))
}

fn wait_for_the_owner(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let toy::Waits { question } = unit.payload()?;
    cx.workspace()?;
    let woke = cx.wait_on(Wait::on([On::Question(QuestionRef::Name(question))]))?;
    Ok(Outcome::Finished {
        note: woke
            .things
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; "),
    })
}

fn checks_of(names: &[String]) -> Vec<RunCheck> {
    names
        .iter()
        .map(|name| RunCheck {
            command: vec![String::from("sh"), toy::check_script(name)],
            ..check(name, "")
        })
        .collect()
}

fn listing_failed(name: &str) -> impl FnOnce(toy::Error) -> Stop {
    move |error| Stop::ObserveFailed {
        name: name.to_owned(),
        why: error.to_string(),
    }
}

fn add_a_check(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let toy::AddsACheck {
        check: name,
        question,
        observes,
    } = unit.payload()?;
    let workspace = cx.workspace()?;
    let listed = if observes {
        cx.observe(&workspace, "checks", |workspace| {
            toy::checks_in(&workspace.path)
        })?
    } else {
        toy::checks_in(&workspace.path).map_err(listing_failed("checks"))?
    };
    let ask = Ask {
        prompt: format!(
            "Add the check `{name}`: a shell script at {} that exits 0.",
            toy::check_script(&name)
        ),
        time_limit: SignedDuration::from_mins(10),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: checks_of(&listed),
        may_start: Vec::new(),
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    };
    let candidate = match cx.session_until_settled(&workspace, &ask, 1)? {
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
    let gate_listed = cx.observe(&workspace, "gate", |workspace| {
        toy::checks_in(&workspace.path)
    })?;
    let gate: Vec<Check> = checks_of(&gate_listed)
        .into_iter()
        .map(Check::Run)
        .collect();
    cx.wait_on(Wait::on([On::Question(QuestionRef::Name(question))]))?;
    match cx.check(&workspace, &candidate, &gate)? {
        Verdict::Pass(checked) => Ok(Outcome::HandedOff(cx.hand_off(&workspace, checked, &gate)?)),
        Verdict::Fail(findings) => Ok(Outcome::Needs {
            question: failed(&findings),
        }),
        Verdict::NoVerdict { check, why } => Ok(Outcome::HandedBack {
            why: format!("{check} gave no verdict: {why}"),
        }),
    }
}

fn start_a_job_and_wait(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let toy::Starts { seconds } = unit.payload()?;
    let workspace = cx.workspace()?;
    let started = cx.start(
        &workspace,
        Run {
            name: String::from("sleep"),
            command: vec![String::from("sleep"), seconds.to_string()],
            time_limit: SignedDuration::from_secs(i64::from(seconds) + 300),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        },
    )?;
    let woke = cx.wait_on(Wait::on([started.on()]))?;
    let note = match started.ran(&woke) {
        Some(ran) => format!("the job ran: {} after {} ms", ran.how, ran.ms),
        None => String::from("the wait woke with the job still going"),
    };
    Ok(Outcome::Finished { note })
}

fn a_session_starts_a_job(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let toy::SessionStarts { seconds } = unit.payload()?;
    let workspace = cx.workspace()?;
    let ask = Ask {
        prompt: format!(
            "This unit only tries out a long job. Start the job `sleep` with the start_job tool; it runs for about {seconds} seconds. Do not wait for it in this session: submit waits with its id straight away, and change no file. When this session is continued with how the job ended, submit done with a report that says how it ended and how long it ran."
        ),
        time_limit: SignedDuration::from_mins(10),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: Vec::new(),
        may_start: vec![Run {
            name: String::from("sleep"),
            command: vec![String::from("sleep"), seconds.to_string()],
            time_limit: SignedDuration::from_secs(i64::from(seconds) + 300),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        }],
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    };
    Ok(match cx.session_until_settled(&workspace, &ask, 1)? {
        Said::Done { report, .. } => Outcome::Finished {
            note: format!("the session said: {report}"),
        },
        Said::Cant { why, .. } => Outcome::Cant { why },
        Said::Needs { question, .. } => Outcome::Needs { question },
        Said::HandsBack { why, .. } | Said::Waits { report: why, .. } => {
            Outcome::HandedBack { why }
        }
        Said::Silent => Outcome::HandedBack {
            why: String::from("the session ended without submitting"),
        },
        Said::Lost { how } => Outcome::HandedBack { why: how },
    })
}

fn solve(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    solve_with(cx, unit, Review::No)
}

fn solve_reviewed(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    solve_with(cx, unit, Review::AfterTheGate)
}

fn solve_gated_by_tests(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let toy::Payload { function: name } = unit.payload()?;
    let gate = [Check::Run(function_tests(&name)?)];
    solve_behind(cx, unit, Review::No, &gate)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Review {
    No,
    AfterTheGate,
}

fn function_tests(name: &str) -> Result<RunCheck, Stop> {
    Ok(RunCheck {
        keyed: Some(Keyed::reads(toy::reads_of(name))?),
        ..check(
            "tests",
            &format!("python3 -m unittest -q {}", toy::test_module(name)),
        )
    })
}

fn solve_with(cx: &mut Cx<'_>, unit: &Unit, review: Review) -> Result<Outcome, Stop> {
    let toy::Payload { function: name } = unit.payload()?;
    let tests = function_tests(&name)?;
    let mut gate = cx.scope_gate()?;
    if gate.is_empty() {
        gate.push(Check::may_change([toy::function_file(&name)])?);
    }
    gate.push(Check::Run(tests));
    solve_behind(cx, unit, review, &gate)
}

fn solve_behind(
    cx: &mut Cx<'_>,
    unit: &Unit,
    review: Review,
    gate: &[Check],
) -> Result<Outcome, Stop> {
    let toy::Payload { function: name } = unit.payload()?;
    let name = &name;
    let tests = function_tests(name)?;
    let may_run = vec![tests.clone()];
    let scoped = !cx.scope_gate()?.is_empty();
    let suite = if scoped {
        Vec::new()
    } else {
        vec![Check::Run(RunCheck {
            command: vec![landing_tests_bin()],
            ..check("written tests", "")
        })]
    };
    let mut workspace = cx.workspace()?;
    let inputs = cx.gather(&workspace, "inputs.md", |workspace| {
        toy::inputs_for(name, &workspace.path)
    })?;
    let mut feedback = match cx.previous_refusal()? {
        Some(previous) => refused(&previous),
        None => String::new(),
    };
    let rounds = match review {
        Review::No => 3,
        Review::AfterTheGate => 5,
    };
    let implementer = Implementer::of(review);
    let mut worker = implementer.worker();
    let mut continues = None;
    for _ in 0..rounds {
        let prompt = match &continues {
            None => format!(
                "{} `{name}` in src/toy/{name}.py.\n\n{}{feedback}",
                toy::ASKS_FOR,
                unit.body
            ),
            Some(_) => {
                format!(
                    "{} `{name}` in src/toy/{name}.py.\n\n{}{feedback}",
                    toy::ASKS_AGAIN_FOR,
                    unit.body
                )
            }
        };
        let ask = Ask {
            prompt,
            time_limit: SignedDuration::from_mins(15),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: may_run.clone(),
            may_start: Vec::new(),
            may_prove: Vec::new(),
            read_first: vec![inputs.clone()],
            worker: worker.clone(),
            continues: continues.take(),
            silent_after: None,
            asks_once_for: Vec::new(),
        };
        let (candidate, session) = match cx.session_until_settled(&workspace, &ask, 2)? {
            Said::Done {
                candidate, session, ..
            } => (candidate, session),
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
        if review == Review::AfterTheGate {
            continues = Some(session);
        }
        match cx.check(&workspace, &candidate, gate)? {
            Verdict::Pass(checked) => {
                if review == Review::AfterTheGate {
                    match cx.review(&workspace, &candidate, &review_ask(name, unit))? {
                        Reviewed::Pass { .. } => {}
                        Reviewed::Fix { findings }
                        | Reviewed::AnotherApproach { why: findings } => {
                            if implementer.hands_fixes_to_claude() {
                                worker = None;
                                continues = None;
                            }
                            feedback = format!(
                                "\n\nA reviewer read your work and asks for these fixes. Where they differ from the unit's description, the reviewer is right:\n{findings}"
                            );
                            continue;
                        }
                        Reviewed::NoVerdict { why } => {
                            return Ok(Outcome::HandedBack {
                                why: format!("the review gave no verdict: {why}"),
                            });
                        }
                    }
                }
                return Ok(Outcome::HandedOff(
                    cx.hand_off(&workspace, checked, &suite)?,
                ));
            }
            Verdict::Fail(findings) => {
                let shared = if scoped {
                    shared_part(&workspace, &candidate, gate, &findings)?
                } else {
                    Vec::new()
                };
                if shared.is_empty() {
                    feedback = failed(&findings);
                } else {
                    match shared_change_landed(cx, &mut workspace, name, &candidate, &shared)? {
                        Ok(landed) => feedback = landed,
                        Err(outcome) => return Ok(outcome),
                    }
                }
            }
            Verdict::NoVerdict { check, why } => {
                return Ok(Outcome::HandedBack {
                    why: format!("{check} gave no verdict: {why}"),
                });
            }
        }
    }
    Ok(Outcome::Needs {
        question: format!("{rounds} rounds did not pass the checks and the review"),
    })
}

fn take_a_change_out(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let gate = [Check::Run(RunCheck {
        command: vec![landing_tests_bin()],
        ..check("written tests", "")
    })];
    work_from_the_body(cx, unit, "Take a landed change out again.", &gate)
}

fn move_to_a_newer_wf(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let gate = [Check::Run(check(
        "harness tests",
        &format!("cargo test --locked --manifest-path {}", toy::MANIFEST),
    ))];
    work_from_the_body(cx, unit, "Move the harness to a newer wf.", &gate)
}

fn work_from_the_body(
    cx: &mut Cx<'_>,
    unit: &Unit,
    asks: &str,
    gate: &[Check],
) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ask = Ask {
        prompt: format!("{asks}\n\n{}", unit.body),
        time_limit: SignedDuration::from_mins(15),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: Vec::new(),
        may_start: Vec::new(),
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
        Said::HandsBack { why, .. } | Said::Waits { report: why, .. } | Said::Lost { how: why } => {
            return Ok(Outcome::HandedBack { why });
        }
        Said::Silent => {
            return Ok(Outcome::HandedBack {
                why: String::from("the session ended without submitting"),
            });
        }
    };
    Ok(match cx.check(&workspace, &candidate, gate)? {
        Verdict::Pass(checked) => Outcome::HandedOff(cx.hand_off(&workspace, checked, gate)?),
        Verdict::Fail(findings) => Outcome::HandedBack {
            why: failed(&findings),
        },
        Verdict::NoVerdict { check, why } => Outcome::HandedBack {
            why: format!("{check} gave no verdict: {why}"),
        },
    })
}

fn listing_build() -> Result<Build, Stop> {
    Ok(Build {
        name: String::from(toy::LISTING),
        command: [
            "sh",
            "-c",
            "mkdir -p listing && ls tests > listing/tests.txt",
        ]
        .map(String::from)
        .to_vec(),
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: Keyed::reads(["tests/*.py"])?,
        keeps: Keeps::new(["listing/**"])?,
    })
}

fn listing_check() -> Result<RunCheck, Stop> {
    Ok(RunCheck {
        command: vec![
            String::from("sh"),
            String::from("-c"),
            format!(
                "grep -q test_ {} && d=\"$PWD\" && while [ \"$d\" != / ]; do d=$(dirname \"$d\"); ! test -e \"$d/{}\" || exit 1; done",
                toy::LISTING_FILE,
                toy::STORE_IN_REPO
            ),
        ],
        keyed: Some(Keyed::reads(["tests/*.py"])?.uses([listing_build()?])?),
        ..check(toy::LISTING, "")
    })
}

fn check_with_a_build(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let toy::Payload { function: name } = unit.payload()?;
    let workspace = cx.workspace()?;
    let inputs = cx.gather(&workspace, "inputs.md", |workspace| {
        toy::inputs_for(&name, &workspace.path)
    })?;
    let ask = Ask {
        prompt: format!(
            "{} `{name}` in src/toy/{name}.py.\n\n{}",
            toy::ASKS_FOR,
            unit.body
        ),
        time_limit: SignedDuration::from_mins(15),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: Vec::new(),
        may_start: Vec::new(),
        may_prove: Vec::new(),
        read_first: vec![inputs],
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    };
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask)? else {
        return Ok(Outcome::HandedBack {
            why: String::from("the session did not say it was done"),
        });
    };
    Ok(
        match cx.check(&workspace, &candidate, &[Check::Run(listing_check()?)])? {
            Verdict::Pass(_) => Outcome::Finished {
                note: String::from("the check that uses the listing passed"),
            },
            Verdict::Fail(findings) => Outcome::HandedBack {
                why: failed(&findings),
            },
            Verdict::NoVerdict { check, why } => Outcome::HandedBack {
                why: format!("{check} gave no verdict: {why}"),
            },
        },
    )
}

fn shared_part(
    workspace: &Workspace,
    candidate: &Candidate,
    gate: &[Check],
    findings: &Findings,
) -> Result<Vec<String>, Stop> {
    let Some(own) = gate.iter().find_map(|check| match check {
        Check::MayChange(own) => Some(own),
        Check::Run(_) => None,
    }) else {
        return Ok(Vec::new());
    };
    if findings.check != Check::MayChange(own.clone()).name() {
        return Ok(Vec::new());
    }
    let changed = toy::changed_between(&workspace.path, &workspace.base, candidate.commit())
        .map_err(|error| Stop::GatherFailed {
            cause: Default::default(),
            name: String::from("the files the candidate changed"),
            why: error.to_string(),
        })?;
    let shared = MayChange::new(toy::SHARED_PATTERNS)?;
    let outside: Vec<String> = own
        .outside(&changed)
        .into_iter()
        .map(String::from)
        .collect();
    if outside.iter().all(|path| shared.allows(path)) {
        Ok(outside)
    } else {
        Ok(Vec::new())
    }
}

fn shared_change_landed(
    cx: &mut Cx<'_>,
    workspace: &mut Workspace,
    name: &str,
    candidate: &Candidate,
    files: &[String],
) -> Result<Result<String, Outcome>, Stop> {
    let files = files.join(" ");
    let commit = candidate.commit();
    let child = cx.add_unit(
        &format!("shared change of {commit}"),
        &NewUnit {
            title: &format!("Change the shared code {name} needs"),
            body: &format!(
                "The unit writing {name} changed shared code, which its scope may not change: {files}. Make that change here instead: bring those files over from its commit with `git checkout {commit} -- {files}`, and change nothing else."
            ),
            kind: toy::SHARED_CHANGE,
            ..NewUnit::default()
        },
    )?;
    let woke = cx.wait_on(Wait {
        on: vec![On::Unit(child)],
        wake_on_stalled: true,
        give_up_after: None,
    })?;
    let landed = woke.things.iter().find_map(|thing| match &thing.stands {
        Stands::Done {
            landed: Some(commit),
            ..
        } => Some(commit.clone()),
        _ => None,
    });
    Ok(match landed {
        Some(commit) => match cx.rebase_onto_tip(workspace)? {
            Rebase::Onto { head, onto } => {
                workspace.head = head;
                workspace.base = onto;
                Ok(format!(
                    "\n\nThis unit may change only src/toy/{name}.py. {} as {commit}. The work tree now includes it. Continue from there.",
                    toy::LANDED_ON_THE_TIP
                ))
            }
            Rebase::Conflict { onto } => Err(Outcome::Needs {
                question: format!(
                    "The work on {name} conflicts with {onto} after the shared change landed as {commit}. How should they be combined?"
                ),
            }),
        },
        None => Err(Outcome::Needs {
            question: format!(
                "the shared change {name} needs did not land: {}",
                woke.things
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        }),
    })
}

fn change_shared_code(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let gate = cx.scope_gate()?;
    if gate.is_empty() {
        return Ok(Outcome::Cant {
            why: format!(
                "a shared change is landed by the shared scope's lander: run the toy with {} set",
                toy::SCOPES_ENV
            ),
        });
    }
    let workspace = cx.workspace()?;
    let mut feedback = String::new();
    for _ in 0..3 {
        let ask = Ask {
            prompt: format!(
                "Make this change to the shared code that every function in src/toy/ reads. Change only {}.\n\n{}{feedback}",
                toy::SHARED_PATTERNS.join(", "),
                unit.body
            ),
            time_limit: SignedDuration::from_mins(15),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: Vec::new(),
            may_start: Vec::new(),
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
                return Ok(Outcome::HandedOff(cx.hand_off(&workspace, checked, &[])?));
            }
            Verdict::Fail(findings) => feedback = failed(&findings),
            Verdict::NoVerdict { check, why } => {
                return Ok(Outcome::HandedBack {
                    why: format!("{check} gave no verdict: {why}"),
                });
            }
        }
    }
    Ok(Outcome::Needs {
        question: String::from("3 rounds did not pass the shared scope's checks"),
    })
}

fn review_ask(name: &str, unit: &Unit) -> ReviewAsk {
    let specification = toy::function_named(name)
        .map_or("Its tests are its specification.", |function| {
            function.description
        });
    ReviewAsk {
        prompt: format!(
            "Review the implementation of `{name}` in src/toy/{name}.py, written for the unit below.\n\nThe function's specification, which is right wherever the unit's description says otherwise: {specification}\nIts tests are in tests/test_{name}.py.\n\nThe unit's description, which may hold a mistake:\n{}\n\nThe specification overrides the description, even where the description gives an explicit example. Ask for a fix if the code departs from the specification anywhere, including in a case the tests do not cover. The unit may change only src/toy/{name}.py, so ask for nothing outside it, such as a new test. Pass it if it follows the specification.",
            unit.body
        ),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else: false,
        another_approach: None,
    }
}

fn run_the_suite(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let ran = cx.run(
        &workspace,
        Run {
            name: String::from("suite"),
            command: ["python3", "-m", "unittest", "discover", "-q", "-s", "tests"]
                .map(String::from)
                .to_vec(),
            time_limit: SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        },
    )?;
    Ok(Outcome::Finished {
        note: format!("the whole suite ran: {}", ran.how),
    })
}

fn measure_the_tip(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let tip = cx.workspace_at_tip()?;
    let measured = suite_measured_in(cx, &tip)?;
    Ok(Outcome::Finished {
        note: verdicts_of(&measured),
    })
}

fn suite_measured_in(cx: &mut Cx<'_>, workspace: &Workspace) -> Result<Vec<Measured>, Stop> {
    let suite = RunCheck {
        command: toy::suite_command(),
        ..check(toy::SUITE_CHECK, "")
    };
    cx.measure(workspace, &[suite])
}

fn verdicts_of(measured: &[Measured]) -> String {
    let verdicts: Vec<String> = measured
        .iter()
        .map(|one| {
            let verdict = match &one.judged {
                Judged::Pass => String::from("pass"),
                Judged::Fail { why, .. } => format!("fail ({why})"),
                Judged::NoVerdict { why } => format!("no verdict ({why})"),
            };
            format!("{} {verdict} at {}", one.check, one.commit)
        })
        .collect();
    format!("measured {}", verdicts.join(", "))
}

fn ends_of_failed_output(measured: &[Measured]) -> String {
    measured
        .iter()
        .filter(|one| matches!(one.judged, Judged::Fail { .. }))
        .filter_map(|one| {
            let tail = one.output_tail.as_deref()?.trim_end();
            (!tail.is_empty()).then(|| format!("\nThe end of {}'s output:\n{tail}", one.check))
        })
        .collect()
}

fn write_every_function(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let toy::Whole { functions } = unit.payload()?;
    let start = cx.workspace_at_tip()?;
    let unwritten = cx.gather(&start, "unwritten.txt", |workspace| {
        toy::unwritten_among(&workspace.path, &functions)
    })?;
    let listed = start.path.join(unwritten.relative_path());
    let listed = std::fs::read_to_string(&listed).map_err(|error| Stop::GatherFailed {
        cause: Default::default(),
        name: unwritten.name().to_owned(),
        why: format!("{}: {error}", listed.display()),
    })?;
    let mut children: Vec<(&str, On)> = Vec::new();
    for name in listed.lines() {
        let description = toy::function_named(name)
            .map_or("Implement it so that its tests pass.", |function| {
                function.description
            });
        let payload = wf::json!(toy::Payload {
            function: name.to_owned(),
        });
        let id = cx.add_unit(
            name,
            &NewUnit {
                title: &format!("Write {name}"),
                body: description,
                kind: "unit",
                payload: Some(&payload),
                ..NewUnit::default()
            },
        )?;
        children.push((name, On::Unit(id)));
    }
    let mut left: Vec<On> = children.iter().map(|(_, child)| child.clone()).collect();
    let mut ended: Vec<Standing> = Vec::new();
    let mut stalled: Vec<Standing> = Vec::new();
    while !left.is_empty() {
        let woke = cx.wait_on(Wait {
            on: left,
            wake_on_stalled: true,
            give_up_after: None,
        })?;
        left = Vec::new();
        for thing in woke.things {
            if thing.stands.ended() {
                ended.push(thing);
            } else if thing.stands.stalled() {
                stalled.push(thing);
            } else {
                left.push(thing.on);
            }
        }
    }
    let tip = cx.workspace_at_tip()?;
    let missing = cx.observe(&tip, "unwritten at the tip", |workspace| {
        toy::unwritten_among(&workspace.path, &functions)
    })?;
    let measured = suite_measured_in(cx, &tip)?;
    let verdicts = verdicts_of(&measured);
    let passed = measured.iter().all(|one| one.judged == Judged::Pass);
    if missing.is_empty() && passed {
        let said = |things: &[Standing]| match things {
            [] => String::from("none"),
            things => things
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; "),
        };
        return Ok(Outcome::Finished {
            note: format!(
                "ended: {}; stalled: {}; {verdicts}",
                said(&ended),
                said(&stalled)
            ),
        });
    }
    let became_of = |name: &str| {
        children
            .iter()
            .find(|(function, _)| *function == name)
            .and_then(|(_, child)| {
                ended
                    .iter()
                    .chain(&stalled)
                    .find(|thing| &thing.on == child)
            })
            .map_or_else(
                || String::from("this attempt filed no child for it, since it was written when the attempt began"),
                ToString::to_string,
            )
    };
    let unwritten = if missing.is_empty() {
        String::from("every function is written")
    } else {
        missing
            .lines()
            .map(|name| format!("{name} is not written ({})", became_of(name)))
            .collect::<Vec<_>>()
            .join("; ")
    };
    Ok(Outcome::Cant {
        why: format!(
            "{unwritten}; {verdicts}{}",
            ends_of_failed_output(&measured)
        ),
    })
}

fn refused(previous: &PreviousRefusal) -> String {
    let mut feedback = format!(
        "\n\n{} when it was landed ({} so far): {}.",
        toy::DID_NOT_PASS,
        match previous.refusals {
            1 => String::from("once"),
            n => format!("{n} times"),
        },
        previous.refusal.describe()
    );
    match &previous.refusal {
        Refusal::Conflict { .. } => feedback.push_str(
            "\nThe work tree holds that try. Bring it up to date with `git rebase origin/main`, resolve the conflicts, and keep the function correct.",
        ),
        Refusal::Failed(findings) => {
            feedback.push_str(&format!("\n{}", findings.output()));
        }
        _ => {}
    }
    if previous.refusals > 1 {
        feedback.push_str("\nIt has been refused before: read the whole test suite, not only this function's tests, before you change anything.");
    }
    feedback
}

fn failed(findings: &Findings) -> String {
    format!("\n\n{}: {findings}", toy::DID_NOT_PASS)
}
