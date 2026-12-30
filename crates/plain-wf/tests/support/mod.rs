use std::path::Path;
use std::process::Command;

use test_services::command_in_world;

const SET_BY_A_SURROUNDING_FACTORY: &[&str] = &[
    lane::WF_STATE_DIR,
    lane::WF_UNIT,
    lane::WF_ATTEMPT,
    lane::WF_EFFECT,
    lane::WF_PROMPT_FILE,
    lane::WF_REVIEW,
    lane::WF_SUBMIT,
    lane::WF_STARTED_OUTSIDE_A_UNIT,
    lane::CLAUDE_SESSION_VAR,
    lane::T3_THREAD_VAR,
    lane::CONFIG_DIR_VAR,
];

pub fn apart_from_a_surrounding_factory(program: &str, world: &Path) -> Command {
    let mut command = command_in_world(program, world);
    for name in SET_BY_A_SURROUNDING_FACTORY
        .iter()
        .chain(wf::SET_BY_AN_AGENT_APP)
    {
        command.env_remove(name);
    }
    command
}
