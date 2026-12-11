use std::process::ExitCode;

use wf::{
    Checkout, Cx, Factory, Outcome, Run, SessionTool, SignedDuration, Stop, ToolFn, ToolScope,
    Unit, Value, json,
};

pub const SERVES_TOOLS_ONLY: &str =
    "this factory exists to serve session tools to its tests, and works no unit";
pub const GROUND_RULES: &str = "Count with the factory's tools rather than by hand.";

fn main() -> ExitCode {
    Factory::new("tool-factory")
        .program("unit", works_nothing)
        .ground_rules(GROUND_RULES)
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
        .owner_job(shell_run("count_notes", "wc -l < notes.txt", SignedDuration::from_mins(1)))
        .owner_job(shell_run("count_slowly", "sleep 30", SignedDuration::from_mins(1)))
        .owner_job(shell_run("count_too_long", "sleep 30", SignedDuration::from_secs(1)))
        .main()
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
