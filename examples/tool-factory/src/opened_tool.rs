use wf::{Factory, SessionTool, ToolFn, json};

pub const OPENED_TOOL_ENV: &str = "TOOL_FACTORY_OPENED_TOOL";

pub fn register(factory: Factory) -> Factory {
    if std::env::var_os(OPENED_TOOL_ENV).is_none() {
        return factory;
    }
    factory.tool(SessionTool {
        name: String::from("where_to_write"),
        description: String::from("Name the folder a session someone opened writes in"),
        input_schema: json!({ "type": "object" }),
        call: ToolFn::InOpenedSessions(|checkout, _| Ok(checkout.root.display().to_string())),
    })
}
