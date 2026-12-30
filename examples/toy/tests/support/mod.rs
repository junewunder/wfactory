use std::path::Path;
use std::process::Command;

use test_services::command_in_world;

const SET_BY_A_SURROUNDING_FACTORY: &[&str] = &[
    "WF_STATE_DIR",
    "WF_UNIT",
    "WF_ATTEMPT",
    "WF_EFFECT",
    "WF_PROMPT_FILE",
    "WF_REVIEW",
    "WF_SUBMIT",
    "WF_STARTED_OUTSIDE_A_UNIT",
    "CLAUDE_CODE_SESSION_ID",
    "T3CODE_THREAD_ID",
];

pub fn apart_from_a_surrounding_factory(program: &str, world: &Path) -> Command {
    let mut command = command_in_world(program, world);
    for name in SET_BY_A_SURROUNDING_FACTORY {
        command.env_remove(name);
    }
    command
}
