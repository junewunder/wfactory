use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;

const FOLDER: &str = "WF_TEST_FACTORY_FOLDER";
const CALL: &str = "WF_TEST_FACTORY_CALL";
const PLAYED: &str = "played";
const PROGRAMS: &str = "bin";
const PASSED_THROUGH: [&str; 5] = [
    "CARGO_MANIFEST_DIR",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "LD_LIBRARY_PATH",
    "RUST_BACKTRACE",
    "TMPDIR",
];
const GIT_CONFIG: &str = "[user]
\tname = factory
\temail = factory@localhost
[init]
\tdefaultBranch = main
[commit]
\tgpgsign = false
[maintenance]
\tauto = false
[gc]
\tauto = 0
";

thread_local! {
    static CALLS: Cell<u32> = const { Cell::new(0) };
}

pub fn origin_in(folder: &Path) -> PathBuf {
    folder.join("origin.git")
}

pub fn stand_in_for_github(folder: &Path) -> PathBuf {
    folder.join(PROGRAMS).join("gh")
}

pub fn apart(env: &[(&str, &str)], play: impl FnOnce(&Path)) {
    let call = CALLS.replace(CALLS.get() + 1).to_string();
    if let Some(folder) = std::env::var_os(FOLDER).map(PathBuf::from) {
        if std::env::var(CALL).as_deref() == Ok(&call) {
            play(&folder);
            std::fs::write(folder.join(PLAYED), "").unwrap();
        }
        return;
    }
    let thread = std::thread::current();
    let test = thread.name().filter(|name| *name != "main").expect(
        "a rehearsal starts its test again in a process of its own, by the name of the test's thread, and this thread has none: call it from the #[test] function itself",
    );
    let folder = tempfile::tempdir().unwrap();
    let ran = again(test, folder.path(), env)
        .env(CALL, &call)
        .output()
        .unwrap();
    assert!(
        ran.status.success() && folder.path().join(PLAYED).exists(),
        "the rehearsal of {test} failed in its own process ({}):\n{}{}",
        ran.status,
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
}

fn again(test: &str, folder: &Path, env: &[(&str, &str)]) -> Command {
    let programs = folder.join(PROGRAMS);
    let home = folder.join("home");
    for made in [&programs, &home] {
        std::fs::create_dir(made).unwrap();
    }
    std::os::unix::fs::symlink(git(), programs.join("git")).unwrap();
    test_github::install(
        &stand_in_for_github(folder),
        &test_github::state_in(folder),
        &origin_in(folder),
    )
    .unwrap();
    std::fs::write(home.join(".gitconfig"), GIT_CONFIG).unwrap();
    let mut command = Command::new(os::executable().unwrap());
    command
        .args([test, "--exact", "--include-ignored", "--nocapture"])
        .env_clear()
        .envs(
            PASSED_THROUGH
                .iter()
                .filter_map(|name| Some((name, std::env::var_os(name)?))),
        )
        .env("PATH", &programs)
        .env("HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(lane::FRESH_ISSUES_ENV, "1")
        .env(os::ADMISSION_DIR_ENV, folder)
        .envs(env.iter().copied())
        .env(FOLDER, folder);
    command
}

fn git() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .expect("a rehearsal needs git, and there is none on PATH")
}
