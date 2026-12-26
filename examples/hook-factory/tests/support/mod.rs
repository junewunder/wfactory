#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use test_services::command_in_world;

pub static HOLDS_THE_DIGEST_OF_THE_FACTORY: LazyLock<PathBuf> = LazyLock::new(|| {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(env!("CARGO_CRATE_NAME"))
        .join("cache");
    let aside = tempfile::tempdir().unwrap();
    let made = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), aside.path())
        .args(["job", "sweep"])
        .current_dir(aside.path())
        .env("HOME", aside.path())
        .env("WF_STATE_DIR", aside.path().join("state"))
        .env("XDG_CACHE_HOME", &cache)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    cache
});

const SET_BY_A_SURROUNDING_FACTORY: &[&str] = &[
    "WF_STATE_DIR",
    "WF_UNIT",
    "WF_ATTEMPT",
    "WF_EFFECT",
    "WF_PROMPT_FILE",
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
