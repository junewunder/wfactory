use std::process::ExitCode;

use wf::{
    Ask, Check, ClaudeCode, Cx, Factory, Findings, Outcome, PreviousRefusal, Refusal, Run,
    RunCheck, Said, Script, SignedDuration, Stop, Task, Verdict,
};

fn main() -> ExitCode {
    let factory = Factory::new("toy")
        .program("task", solve)
        .program("suite", run_the_suite)
        .every(
            toy::FILE_UNWRITTEN,
            SignedDuration::from_secs(30),
            toy::file_unwritten,
        );
    match std::env::var("TOY_WORKER") {
        Ok(command) => factory.env("TOY_WORKER", &command).worker(Script {
            command: vec![command],
        }),
        Err(_) => factory.worker(ClaudeCode::new("haiku")),
    }
    .main()
}

fn check(name: &str, command: &str) -> RunCheck {
    RunCheck {
        name: name.to_owned(),
        command: command.split(' ').map(String::from).collect(),
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn landing_tests_bin() -> String {
    std::env::current_exe()
        .map(|exe| exe.with_file_name(toy::LANDING_TESTS_BIN))
        .map(|bin| bin.to_string_lossy().into_owned())
        .unwrap_or_else(|_| String::from(toy::LANDING_TESTS_BIN))
}

fn solve(cx: &mut Cx<'_>, task: &Task) -> Result<Outcome, Stop> {
    let toy::Payload { function: name } = task.payload()?;
    let name = &name;
    let tests = check(
        "tests",
        &format!("python3 -m unittest -q {}", toy::test_module(name)),
    );
    let may_run = vec![tests.clone()];
    let gate = [
        Check::may_change([format!("src/toy/{name}.py")])?,
        Check::Run(tests),
    ];
    let suite = [Check::Run(RunCheck {
        command: vec![landing_tests_bin(), name.clone()],
        ..check("written tests", "")
    })];
    let workspace = cx.workspace()?;
    let inputs = cx.gather(&workspace, "inputs.md", |workspace| {
        toy::inputs_for(name, &workspace.path)
    })?;
    let mut feedback = match cx.previous_refusal()? {
        Some(previous) => refused(&previous),
        None => String::new(),
    };
    for _ in 0..3 {
        let ask = Ask {
            prompt: format!(
                "Implement the function `{name}` in src/toy/{name}.py.\n\n{}{feedback}",
                task.body
            ),
            time_limit: SignedDuration::from_mins(15),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: may_run.clone(),
            read_first: vec![inputs.clone()],
            silent_after: None,
        };
        let candidate = match cx.session(&workspace, &ask)? {
            Said::Done { candidate, .. } => candidate,
            Said::Cant { why } => return Ok(Outcome::Cant { why }),
            Said::Needs { question } => return Ok(Outcome::Needs { question }),
            Said::HandsBack { why } => return Ok(Outcome::HandedBack { why }),
            Said::Silent => {
                return Ok(Outcome::HandedBack {
                    why: String::from("the session ended without submitting"),
                });
            }
            Said::Lost { how } => return Ok(Outcome::HandedBack { why: how }),
        };
        match cx.check(&workspace, &candidate, &gate)? {
            Verdict::Pass(checked) => {
                return Ok(Outcome::HandedOff(
                    cx.hand_off(&workspace, checked, &suite)?,
                ));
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
        question: String::from("three rounds did not pass the checks"),
    })
}

fn run_the_suite(cx: &mut Cx<'_>, _task: &Task) -> Result<Outcome, Stop> {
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

fn refused(previous: &PreviousRefusal) -> String {
    let mut feedback = format!(
        "\n\nThe last try did not pass when it was landed ({} so far): {}.",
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
            feedback.push_str(&format!("\n{}", findings.output_tail));
        }
        _ => {}
    }
    if previous.refusals > 1 {
        feedback.push_str("\nIt has been refused before: read the whole test suite, not only this function's tests, before you change anything.");
    }
    feedback
}

fn failed(findings: &Findings) -> String {
    format!(
        "\n\nThe last try did not pass: the check {} failed ({}):\n{}",
        findings.check, findings.why, findings.output_tail
    )
}
