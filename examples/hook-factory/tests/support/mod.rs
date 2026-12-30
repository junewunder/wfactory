#![allow(dead_code)]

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
    lane::CLAUDE_SESSION_VAR,
    lane::T3_THREAD_VAR,
];

pub fn hook_factory(world: &Path) -> Command {
    let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), world);
    for name in SET_BY_A_SURROUNDING_FACTORY {
        command.env_remove(name);
    }
    command
        .current_dir(world)
        .env("WF_STATE_DIR", world.join("state"))
        .env(
            "XDG_CONFIG_HOME",
            world.join("config-with-no-machine-limits"),
        );
    command
}
