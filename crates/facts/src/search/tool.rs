use serde::Deserialize;
use wf::{Checkout, SessionTool, ToolFn, Value, json};

use super::asked::{Asked, Wanted};
use super::found::find;
use crate::sessions::Sessions;

const TOOL: &str = "find_session";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    #[serde(default)]
    words: String,
    file: Option<String>,
    commit: Option<String>,
    issue: Option<String>,
}

pub fn find_tool() -> SessionTool {
    let text = |description: &str| json!({"type": "string", "description": description});
    SessionTool {
        name: TOOL.into(),
        description: String::from(
            "Find the past session of this repository in which something was done, instead of searching the app's transcript files. Looks in what a person typed, the agent's last message of each turn, the names of changed files and the subjects of commits, never in what a session read. Give at least one argument. Each result has the date, the request, the line that matched, the session's id and the command that resumes it. This session is left out.",
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "words": text("Words to look for, in any order. Sessions with all of them come first"),
                "file": text("Only sessions that changed this file: its path, or the end of one"),
                "commit": text("Only sessions that made this commit"),
                "issue": text("Only sessions about this issue: 12, OWNER/REPO#12 or its address")
            },
            "additionalProperties": false
        }),
        call: ToolFn::Anywhere(answer),
    }
}

fn answer(checkout: &Checkout<'_>, arguments: &Value) -> Result<String, String> {
    let arguments = Arguments::deserialize(arguments).map_err(|error| error.to_string())?;
    find_in(checkout, &arguments).map_err(|error| format!("{error:#}"))
}

fn find_in(checkout: &Checkout<'_>, arguments: &Arguments) -> anyhow::Result<String> {
    let wanted = Wanted {
        words: vec![&arguments.words],
        file: arguments.file.as_deref(),
        commit: arguments.commit.as_deref(),
        issue: arguments.issue.as_deref(),
    };
    let asked = Asked::of(&wanted, checkout.root)?;
    let sessions = Sessions::of_checkout(
        Ok(checkout.root),
        checkout.state_dir,
        std::iter::empty(),
        &[],
    )?;
    Ok(find(&asked, &sessions, checkout.root, checkout.state_dir)?.in_words())
}
