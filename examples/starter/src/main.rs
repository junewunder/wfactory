use std::path::Path;
use std::process::{Command, ExitCode};

use guards::{kept, packs};
use wf::hook::Limits;
use wf::{Checkout, Factory, Run, SessionTool, SignedDuration, ToolFn, Value, json};

const GROUND_RULES: &str = "Call where_work_stands before the first edit, so the work builds on what is already under way.";

const LONGEST_LOOK_OF_A_GUARD: SignedDuration = SignedDuration::from_secs(5);

fn main() -> ExitCode {
    let factory = Factory::new("starter")
        .built_from("examples/starter/Cargo.toml", env!("CARGO_BIN_NAME"))
        .ground_rules(GROUND_RULES)
        .tool(SessionTool {
            name: String::from("where_work_stands"),
            description: String::from(
                "Show this checkout's branch and uncommitted files, and every work tree of the repository with the branch it is on",
            ),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            call: ToolFn::Anywhere(where_work_stands),
        })
        .operator_job(Run {
            name: String::from("verify_objects"),
            command: ["git", "fsck", "--full", "--no-progress"]
                .map(String::from)
                .to_vec(),
            time_limit: SignedDuration::from_mins(30),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        })
        .guard_pack(packs::everyday())
        .hook_limits(Limits {
            before_tool: LONGEST_LOOK_OF_A_GUARD,
            ..Limits::default()
        });
    kept::register(together::register(factory)).main(wf::revision!())
}

fn where_work_stands(checkout: &Checkout<'_>, _: &Value) -> Result<String, String> {
    let status = git(
        checkout.root,
        &["--no-optional-locks", "status", "--short", "--branch"],
    )?;
    let work_trees = git(checkout.root, &["worktree", "list"])?;
    Ok(format!(
        "This checkout, {}:\n{status}\nEvery work tree:\n{work_trees}",
        checkout.root.display()
    ))
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let asked = args.join(" ");
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|error| format!("cannot run git {asked}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {asked} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
