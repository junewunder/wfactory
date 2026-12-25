use wf::{Factory, SessionTool, ToolFn, Value, json};

pub const CRASHING_TOOL_ENV: &str = "TOOL_FACTORY_CRASHING_TOOL";
const LETTERS: [&str; 3] = ["a", "b", "c"];

pub fn register(factory: Factory) -> Factory {
    if std::env::var_os(CRASHING_TOOL_ENV).is_none() {
        return factory;
    }
    factory.tool(SessionTool {
        name: String::from("letter_at"),
        description: String::from("Name the letter at an index, and crash where there is none"),
        input_schema: json!({
            "type": "object",
            "properties": { "index": { "type": "integer" } },
            "required": ["index"],
            "additionalProperties": false
        }),
        call: ToolFn::Anywhere(|_, arguments| Ok(LETTERS[index_in(arguments)].to_owned())),
    })
}

fn index_in(arguments: &Value) -> usize {
    arguments["index"]
        .as_u64()
        .and_then(|index| usize::try_from(index).ok())
        .unwrap_or_default()
}
