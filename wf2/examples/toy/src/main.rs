use std::process::ExitCode;

use wf::{
    Ask, Check, ClaudeCode, Cx, Factory, Findings, Outcome, Refusal, Said, Script, SignedDuration,
    Stop, Task, Verdict,
};

fn main() -> ExitCode {
    let factory = Factory::new("toy").program("task", solve);
    match std::env::var("TOY_WORKER") {
        Ok(command) => factory.worker(Script {
            command: vec![command],
        }),
        Err(_) => factory.worker(ClaudeCode::new("haiku")),
    }
    .main()
}

fn check(name: &str, command: &str) -> Check {
    Check {
        name: name.to_owned(),
        command: command.split(' ').map(String::from).collect(),
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
    }
}

fn solve(cx: &mut Cx<'_>, task: &Task) -> Result<Outcome, Stop> {
    let name = &task.title;
    let gate = [check(
        "tests",
        &format!("python3 -m unittest -q tests.test_{name}"),
    )];
    let suite = [check("suite", "python3 -m unittest discover -q -s tests")];
    let workspace = cx.workspace()?;
    let mut feedback = String::new();
    for _ in 0..3 {
        let ask = Ask {
            prompt: format!(
                "Implement the function `{name}` in src/toy/{name}.py.\n\n{}\n\nIts tests are in tests/test_{name}.py.{feedback}",
                task.body
            ),
            time_limit: SignedDuration::from_mins(15),
            memory_max: None,
            may_run: vec![gate[0].command.clone()],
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
        let checked = match cx.check(&workspace, &candidate, &gate)? {
            Verdict::Pass(checked) => checked,
            Verdict::Fail(findings) => {
                feedback = failed(&findings);
                continue;
            }
            Verdict::NoVerdict { check, why } => {
                return Ok(Outcome::HandedBack {
                    why: format!("{check} gave no verdict: {why}"),
                });
            }
        };
        match cx.land(&workspace, checked, &suite)? {
            Ok(landed) => return Ok(Outcome::Landed(landed)),
            Err(Refusal::Conflict { onto }) => {
                return Ok(Outcome::HandedBack {
                    why: format!("the work conflicts with {onto}"),
                });
            }
            Err(Refusal::Failed(findings)) => feedback = failed(&findings),
            Err(Refusal::NoVerdict { check, why }) => {
                feedback = format!("\n\nThe last try did not pass: {check} gave no verdict: {why}");
            }
            Err(refusal @ Refusal::Broken { .. }) => {
                feedback = format!("\n\nThe last try did not pass: {}", refusal.describe());
            }
            Err(Refusal::KeptMoving { rounds }) => {
                feedback = format!(
                    "\n\nThe last try did not pass: the branch moved {rounds} times while it landed"
                );
            }
        }
    }
    Ok(Outcome::Needs {
        question: String::from("three rounds did not pass the checks"),
    })
}

fn failed(findings: &Findings) -> String {
    format!(
        "\n\nThe last try did not pass: the check {} failed ({}):\n{}",
        findings.check, findings.why, findings.output_tail
    )
}
