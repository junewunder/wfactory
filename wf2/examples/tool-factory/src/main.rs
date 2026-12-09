use std::process::ExitCode;

use wf::{Cx, Factory, Outcome, SessionTool, Stop, ToolScope, Unit, Value, json};

pub const SERVES_TOOLS_ONLY: &str =
    "this factory exists to serve session tools to its tests, and works no unit";

fn main() -> ExitCode {
    Factory::new("tool-factory")
        .program("unit", works_nothing)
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
            call: count_lines,
        })
        .main()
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
