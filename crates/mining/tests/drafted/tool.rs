use wf::{Checkout, SessionTool, ToolFn, Value, json};

pub fn tool() -> SessionTool {
    SessionTool {
        name: String::from("inline_script_61ebea92"),
        description: String::from(
            "REPLACE THIS: what it answers and when to call it, for sessions that write another inline script for the same work",
        ),
        input_schema: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        call: ToolFn::Anywhere(answer),
    }
}

fn answer(_: &Checkout<'_>, _: &Value) -> Result<String, String> {
    Err(String::from("REPLACE THIS: look the answer up here"))
}
