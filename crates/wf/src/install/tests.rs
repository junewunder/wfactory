mod apps;
mod asks;
mod codex_config;
mod mcp_json;
mod on_the_path;
mod pinned;
mod strangers;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};
use test_services::MadeOnce;
use wait_timeout::ChildExt;

use super::hooks::{CLAUDE_SETTINGS, CODEX_HOOKS};
use super::{
    Found, Install, MCP_JSON, Written, a_worktrees_build, is_built_where_the_main_checkout_builds,
};
use crate::cli::FOR_ITS_RUN;
use crate::output::Render;

fn gbaa() -> Install {
    Install::new("gbaa", "harness/Cargo.toml", "gbaa-factory").unwrap()
}

fn repo_with_manifest(dir: &Path) {
    static MADE: MadeOnce = MadeOnce::new();
    MADE.put_in(dir, |dir| {
        let status = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::create_dir_all(dir.join("harness")).unwrap();
        std::fs::write(dir.join("harness/Cargo.toml"), "").unwrap();
    })
    .unwrap();
}

#[test]
fn a_name_or_manifest_the_shim_cannot_carry_is_refused_naming_the_fix() {
    let absolute = Install::new("gbaa", "/home/x/harness/Cargo.toml", "gbaa").unwrap_err();
    assert!(absolute.to_string().contains("relative to the repo's top"));
    let climbs = Install::new("gbaa", "../gbaa/Cargo.toml", "gbaa").unwrap_err();
    assert!(climbs.to_string().contains("no '..'"));
    let not_cargo = Install::new("gbaa", "harness", "gbaa").unwrap_err();
    assert!(not_cargo.to_string().contains("Cargo.toml"));
    let spaced = Install::new("my factory", "Cargo.toml", "gbaa").unwrap_err();
    assert!(spaced.to_string().contains("Factory::new"));
}

#[test]
fn the_shim_runs_cargo_on_the_manifest_of_the_checkout_it_is_run_in() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    os::write_program(
        bin.join("cargo"),
        "#!/bin/sh\n[ \"$1\" = run ] || exit 0\nprintf '%s\\n' \"$@\" \"built from $WF_BUILT_FROM\"\n",
    )
    .unwrap();
    let installed = gbaa().install_shim(&bin, None).unwrap();
    assert!(installed.changed);
    let checkout = dir.path().join("checkout");
    std::fs::create_dir_all(checkout.join("sub")).unwrap();
    repo_with_manifest(&checkout);
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let ran = Command::new(bin.join("gbaa"))
        .args(["lane", "--name", "a b"])
        .current_dir(checkout.join("sub"))
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let top = checkout.canonicalize().unwrap();
    assert_eq!(
        String::from_utf8(ran.stdout).unwrap(),
        format!(
            "run\n-q\n--release\n--manifest-path\n{}/harness/Cargo.toml\n--bin\ngbaa-factory\n--\nlane\n--name\na b\nbuilt from {}\n",
            top.display(),
            top.display()
        )
    );
}

struct Typed {
    dir: tempfile::TempDir,
    install: Install,
}

const LONG_BUILD: &str =
    "gbaa: building the factory from this checkout, TOP: the command follows when it is built\n";

impl Typed {
    fn with(cargo: &str, factory: &str) -> Typed {
        Typed::of(gbaa(), cargo, factory)
    }

    fn of(install: Install, cargo: &str, factory: &str) -> Typed {
        let typed = Typed {
            dir: tempfile::tempdir().unwrap(),
            install,
        };
        let at = |name: &str| typed.dir.path().join(name);
        std::fs::create_dir_all(at("bin")).unwrap();
        std::fs::create_dir_all(at("checkout")).unwrap();
        repo_with_manifest(&at("checkout"));
        typed.install.install_shim(&at("bin"), None).unwrap();
        let built = at(&typed.install.bin);
        os::write_program(&built, format!("#!/bin/sh\n{factory}\n")).unwrap();
        os::write_program(
            at("bin/cargo"),
            format!(
                "#!/bin/sh\nif [ \"$1\" = build ]; then\n{cargo}\nexit\nfi\nexec '{}'\n",
                built.display()
            ),
        )
        .unwrap();
        typed
    }

    fn command(&self) -> Command {
        let bin = self.dir.path().join("bin");
        let mut command = Command::new(bin.join(&self.install.name));
        command
            .args(["status", "--json"])
            .current_dir(self.dir.path().join("checkout"))
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        command
    }

    fn long_build(&self) -> String {
        let top = self.dir.path().join("checkout").canonicalize().unwrap();
        LONG_BUILD.replace("TOP", &top.display().to_string())
    }

    fn says(&self) -> (Option<i32>, String, String) {
        let ran = self.command().output().unwrap();
        (
            ran.status.code(),
            String::from_utf8(ran.stdout).unwrap(),
            String::from_utf8(ran.stderr).unwrap(),
        )
    }
}

#[test]
fn the_shim_says_once_that_a_long_build_is_one_before_the_commands_own_output() {
    let typed = Typed::with("sleep 3", "echo '{\"lanes\": 0}'\necho 'its own words' >&2");
    let (code, stdout, stderr) = typed.says();
    assert_eq!(code, Some(0));
    assert_eq!(
        serde_json::from_str::<Value>(&stdout).unwrap(),
        json!({"lanes": 0})
    );
    assert_eq!(stderr, format!("{}its own words\n", typed.long_build()));
}

#[test]
fn the_shim_calls_no_long_command_a_build() {
    let typed = Typed::with("sleep 0.3", "sleep 5\necho '{}'");
    assert_eq!(typed.says(), (Some(0), String::from("{}\n"), String::new()));
}

#[test]
fn a_long_command_of_a_factory_named_as_its_binary_is_called_no_build_after_a_quick_one() {
    let named_as_its_binary = || Install::new("gbaa", "harness/Cargo.toml", "gbaa").unwrap();
    let built = Typed::of(named_as_its_binary(), "sleep 0.3", "sleep 4\necho '{}'");
    assert_eq!(built.says(), (Some(0), String::from("{}\n"), String::new()));

    let failed = Typed::of(
        named_as_its_binary(),
        "sleep 0.3\necho 'error: no such crate' >&2\nexit 101",
        "",
    );
    let release = failed.dir.path().join("checkout/target/release");
    std::fs::create_dir_all(&release).unwrap();
    os::write_program(
        release.join("gbaa"),
        "#!/bin/sh\n[ \"$1\" != stand-in-for-a-failed-build ] || { echo 'an older build runs'; exit; }\nsleep 4\necho '{}'\n",
    )
    .unwrap();
    assert_eq!(
        failed.says(),
        (
            Some(0),
            String::from("{}\n"),
            String::from("an older build runs\n")
        )
    );
}

#[test]
fn a_failed_build_gives_cargos_errors_and_status_and_nothing_waits_for_the_watch() {
    let quick = Typed::with("sleep 0.3\necho 'error: no such crate' >&2\nexit 101", "");
    assert_eq!(
        quick.says(),
        (
            Some(101),
            String::new(),
            String::from("error: no such crate\n")
        )
    );
    let long = Typed::with("sleep 3\necho 'error: no such crate' >&2\nexit 101", "");
    assert_eq!(
        long.says(),
        (
            Some(101),
            String::new(),
            format!("{}error: no such crate\n", long.long_build())
        )
    );
}

#[test]
fn a_failed_build_leaves_the_words_to_the_newest_older_build_that_says_it_stands_in() {
    let launched = Launched::new();
    launched.set("fails");
    let stands_in_for_status = "if [ \"$1\" = stand-in-for-a-failed-build ]; then\n\
         [ \"$3 $4\" = '-- status' ] && echo \"$0 stands in for $2\"\nexit\nfi";
    let from_before_it_could_be_asked =
        "if [ \"$1\" = stand-in-for-a-failed-build ]; then echo 'no such command' >&2; exit 2; fi";
    let main = launched.main().canonicalize().unwrap();
    let compiler_said = "warning: \"made\" up\nerror: no \"such\\\" crate\n";

    launched.built(RELEASE, from_before_it_could_be_asked, 0);
    launched.built(CRATES_RELEASE, stands_in_for_status, 9);
    launched.built(RUNS_COPY, stands_in_for_status, 5);
    let (ran, said, why) = launched.types(&main, &["status", "a b"]);
    assert!(ran, "{why}");
    assert_eq!(said, format!("{RUNS_COPY} status a b heard \n"));
    assert_eq!(
        why,
        format!(
            "{} stands in for {}\n",
            main.join(RUNS_COPY).display(),
            main.display()
        )
    );

    let (ran, said, why) = launched.types(&main, &["up"]);
    assert!(!ran);
    assert_eq!(said, "");
    assert_eq!(why, compiler_said);
    assert_eq!(launched.cargo_ran(), ["build", "build"]);
}

#[test]
fn running_starts_the_newest_copy_a_run_keeps_and_builds_nothing() {
    let launched = Launched::new();
    let main = launched.main().canonicalize().unwrap();
    let asks = ["--running", "status", "a b"];

    let (ran, said, why) = launched.types(&main, &asks);
    assert!(!ran, "{said}");
    assert!(why.contains("no run has a copy of the factory"), "{why}");

    launched.built(RELEASE, "", 0);
    launched.built(".wf/run/0b/gbaa-factory", "", 9);
    launched.built(RUNS_COPY, "", 5);
    let (ran, said, why) = launched.types(&main, &asks);
    assert!(ran, "{why}");
    assert_eq!(said, format!("{RUNS_COPY} status a b heard \n"));
    assert_eq!(launched.cargo_ran(), Vec::<String>::new());
}

#[test]
fn an_interrupt_ends_the_build_and_the_shim_and_nothing_is_said_after_it() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let typed = Typed::with(
        "echo started >\"$STARTED\"\nsh -c 'sleep 3; echo survived >&2'",
        "echo built",
    );
    let started = typed.dir.path().join("started");
    let mut child = typed
        .command()
        .env("STARTED", &started)
        .process_group(0)
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    test_services::until("the build starts", || started.exists());
    let sent = Command::new("sh")
        .args(["-c", "kill -INT -- \"-$1\"", "sh", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut stdout, &mut rest).unwrap();
    let ran = child.wait_with_output().unwrap();
    assert_eq!(ran.status.signal(), Some(2), "{ran:?}");
    assert_eq!(rest, "");
    assert_eq!(String::from_utf8(ran.stderr).unwrap(), "");
}

#[test]
fn the_shim_outside_a_checkout_of_the_repo_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    gbaa().install_shim(&bin, None).unwrap();
    let other = dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&other)
        .status()
        .unwrap();
    assert!(status.success());
    let ran = Command::new(bin.join("gbaa"))
        .arg("status")
        .current_dir(&other)
        .output()
        .unwrap();
    assert!(!ran.status.success());
    let said = String::from_utf8(ran.stderr).unwrap();
    assert!(
        said.contains("run it inside a checkout of the factory's repo"),
        "{said}"
    );
    assert!(said.contains("has no harness/Cargo.toml"), "{said}");
}

fn a_path_with_only(dir: &Path, programs: &[&str]) -> std::path::PathBuf {
    let only = dir.join("only");
    std::fs::create_dir_all(&only).unwrap();
    for program in programs {
        let found = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|entry| entry.join(program))
            .find(|found| found.is_file())
            .unwrap();
        std::os::unix::fs::symlink(found, only.join(program)).unwrap();
    }
    only
}

fn a_path_with_git_and_no_cargo(dir: &Path) -> std::path::PathBuf {
    a_path_with_only(dir, &["git"])
}

#[test]
fn the_shim_with_no_cargo_on_the_path_says_how_to_get_it() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    gbaa().install_shim(&bin, None).unwrap();
    let checkout = dir.path().join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    repo_with_manifest(&checkout);
    let ran = Command::new(bin.join("gbaa"))
        .arg("status")
        .current_dir(&checkout)
        .env("PATH", a_path_with_git_and_no_cargo(dir.path()))
        .output()
        .unwrap();
    assert_eq!(ran.status.code(), Some(127));
    assert_eq!(String::from_utf8(ran.stdout).unwrap(), "");
    let said = String::from_utf8(ran.stderr).unwrap();
    assert_eq!(said.lines().count(), 1, "{said}");
    assert!(said.starts_with("gbaa: "), "{said}");
    assert!(said.contains("rustup"), "{said}");
    assert!(said.contains("~/.cargo/bin"), "{said}");
    assert!(!said.contains("not found"), "{said}");
}

#[test]
fn the_shim_outside_a_checkout_says_so_before_it_looks_for_cargo() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    gbaa().install_shim(&bin, None).unwrap();
    let path = a_path_with_git_and_no_cargo(dir.path());
    let says = |at: &Path| {
        let ran = Command::new(bin.join("gbaa"))
            .arg("status")
            .current_dir(at)
            .env("PATH", &path)
            .env("GIT_CEILING_DIRECTORIES", dir.path())
            .output()
            .unwrap();
        assert_eq!(ran.status.code(), Some(1));
        let said = String::from_utf8(ran.stderr).unwrap();
        assert!(!said.contains("cargo on the PATH"), "{said}");
        said
    };
    let no_repo = dir.path().join("no-repo");
    std::fs::create_dir_all(&no_repo).unwrap();
    let said = says(&no_repo);
    assert!(said.contains("not in a git checkout"), "{said}");
    let other = dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    repo_with_manifest(&other);
    std::fs::remove_file(other.join("harness/Cargo.toml")).unwrap();
    let said = says(&other);
    assert!(said.contains("has no harness/Cargo.toml"), "{said}");
}

#[test]
fn install_replaces_a_shim_written_before_it_looked_for_cargo_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gbaa");
    os::write_program(
        &path,
        r#"#!/bin/sh
# a wf factory's shim, written by its install command: gbaa
top=$(git rev-parse --show-toplevel 2>/dev/null) || {
  echo "gbaa: run it inside a checkout of the factory's repo, main or a worktree: this directory is not in a git checkout" >&2
  exit 1
}
[ -f "$top/harness/Cargo.toml" ] || {
  echo "gbaa: run it inside a checkout of the factory's repo, main or a worktree: $top has no harness/Cargo.toml" >&2
  exit 1
}
export WF_BUILT_FROM="$top"
exec cargo run -q --release --manifest-path "$top/harness/Cargo.toml" --bin gbaa-factory -- "$@"
"#,
    )
    .unwrap();
    let installed = gbaa().install_shim(dir.path(), None).unwrap();
    assert!(installed.changed);
    let said = installed.human();
    assert!(said.starts_with("wrote "), "{said}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), gbaa().shim());
}

#[test]
fn install_refuses_a_file_that_is_not_its_shim_and_rewrites_its_own() {
    let dir = tempfile::tempdir().unwrap();
    os::write_program(dir.path().join("gbaa"), "#!/bin/sh\necho mine\n").unwrap();
    let refused = gbaa().install_shim(dir.path(), None).unwrap_err();
    assert!(
        refused.to_string().contains("is not gbaa's shim"),
        "{refused}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("gbaa")).unwrap(),
        "#!/bin/sh\necho mine\n"
    );
    std::fs::remove_file(dir.path().join("gbaa")).unwrap();
    assert!(gbaa().install_shim(dir.path(), None).unwrap().changed);
    let again = gbaa().install_shim(dir.path(), None).unwrap();
    assert!(!again.changed);
    let moved = Install::new("gbaa", "factory3/Cargo.toml", "gbaa-factory").unwrap();
    assert!(moved.install_shim(dir.path(), None).unwrap().changed);
    assert!(
        std::fs::read_to_string(dir.path().join("gbaa"))
            .unwrap()
            .contains("factory3/Cargo.toml")
    );
}

#[test]
fn install_says_when_its_directory_is_not_on_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = "/usr/bin:/bin";
    assert!(
        !gbaa()
            .install_shim(dir.path(), Some(elsewhere))
            .unwrap()
            .on_path
    );
    let with = format!("/usr/bin:{}", dir.path().display());
    assert!(
        gbaa()
            .install_shim(dir.path(), Some(&with))
            .unwrap()
            .on_path
    );
}

#[test]
fn mcp_install_writes_a_relative_entry_and_keeps_other_servers() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    std::fs::write(
        dir.path().join(MCP_JSON),
        r#"{"other": 1, "mcpServers": {"zed": {"command": "z"}, "wf": {"command": "sh", "args": ["harness/mcp.sh"]}}}"#,
    )
    .unwrap();
    assert_eq!(
        gbaa().mcp_json_drift(dir.path()).map(|drift| drift.found),
        Some(Found::Differs)
    );
    assert_eq!(
        gbaa().write_mcp_json(dir.path()).unwrap().done,
        Written::Updated
    );
    let text = std::fs::read_to_string(dir.path().join(MCP_JSON)).unwrap();
    assert!(!text.contains(&dir.path().display().to_string()));
    let file: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        file,
        json!({
            "other": 1,
            "mcpServers": {
                "zed": {"command": "z"},
                "wf": gbaa().mcp_entry()
            }
        })
    );
    assert!(text.find("\"other\"") < text.find("\"zed\""));
    assert!(text.find("\"zed\"") < text.find("\"wf\""));
    assert_eq!(gbaa().mcp_json_drift(dir.path()), None);
    assert_eq!(
        gbaa().write_mcp_json(dir.path()).unwrap().done,
        Written::Unchanged
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join(MCP_JSON)).unwrap(),
        text
    );
}

#[test]
fn the_entry_that_started_only_from_the_top_is_drift_that_mcp_install_replaces() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    gbaa().write_mcp_json(dir.path()).unwrap();
    std::fs::write(
        dir.path().join(MCP_JSON),
        r#"{"mcpServers": {"wf": {"command": "sh", "args": ["harness/mcp.sh"]}}}"#,
    )
    .unwrap();
    let drift = gbaa().mcp_json_drift(dir.path()).unwrap();
    assert_eq!(drift.found, Found::Differs);
    assert!(drift.line().contains("run `gbaa mcp --install`"));
    assert_eq!(
        gbaa().write_mcp_json(dir.path()).unwrap().done,
        Written::Updated
    );
    assert_eq!(gbaa().mcp_json_drift(dir.path()), None);
}

#[test]
fn mcp_install_makes_the_file_when_there_is_none() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    assert_eq!(
        gbaa().mcp_json_drift(dir.path()).map(|drift| drift.found),
        Some(Found::NoFile)
    );
    assert_eq!(
        gbaa().write_mcp_json(dir.path()).unwrap().done,
        Written::Added
    );
    assert_eq!(gbaa().mcp_json_drift(dir.path()), None);
}

#[test]
fn mcp_install_leaves_a_file_that_is_not_json() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    std::fs::write(dir.path().join(MCP_JSON), "{ nope").unwrap();
    let drift = gbaa().mcp_json_drift(dir.path()).unwrap();
    assert_eq!(drift.found, Found::NotJson);
    assert!(drift.line().contains("run `gbaa mcp --install`"));
    let refused = gbaa().write_mcp_json(dir.path()).unwrap_err();
    assert!(refused.to_string().contains("is not JSON"), "{refused}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join(MCP_JSON)).unwrap(),
        "{ nope"
    );
}

#[test]
fn outside_the_factorys_repo_nothing_is_reported_and_mcp_install_refuses() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(gbaa().mcp_json_drift(dir.path()), None);
    let refused = gbaa().write_mcp_json(dir.path()).unwrap_err();
    assert!(
        refused.to_string().contains("has no harness/Cargo.toml"),
        "{refused}"
    );
    assert!(!dir.path().join(MCP_JSON).exists());
}

#[test]
fn mcp_install_leaves_a_file_whose_servers_are_not_an_object() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    for held in ["[]", r#"{"mcpServers": []}"#] {
        std::fs::write(dir.path().join(MCP_JSON), held).unwrap();
        let refused = gbaa().write_mcp_json(dir.path()).unwrap_err();
        assert!(
            refused.to_string().contains("mcp --install leaves it"),
            "{refused}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(MCP_JSON)).unwrap(),
            held
        );
    }
    assert!(!dir.path().join(".mcp.json.wf-install").exists());
}

#[test]
fn a_directory_on_the_path_by_another_spelling_counts_as_on_it() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, dir.path().join("link")).unwrap();
    let var = dir.path().join("link").display().to_string();
    assert!(gbaa().install_shim(&real, Some(&var)).unwrap().on_path);
}

#[test]
fn up_refuses_a_build_the_shim_made_in_a_worktree_wherever_its_target_directory_is_and_one_under_a_worktree_whatever_it_inherited()
 {
    let main = Path::new("/repo");
    let tree = Path::new("/trees/t1");
    let shared = Path::new("/home/x/.cache/target/release/gbaa-factory");
    let refused = a_worktrees_build(shared, Some(tree), Some(tree), main).unwrap();
    assert!(
        refused.contains("built from the checkout /trees/t1, not the main checkout /repo")
            && refused.contains("run up from the main checkout /repo"),
        "{refused}"
    );
    assert!(a_worktrees_build(shared, Some(tree), Some(main), main).is_some());
    assert_eq!(
        a_worktrees_build(shared, Some(main), Some(main), main),
        None
    );
    assert_eq!(
        a_worktrees_build(shared, Some(main), Some(tree), main),
        None
    );
    let inherited = a_worktrees_build(
        Path::new("/trees/t1/target/release/gbaa-factory"),
        Some(main),
        Some(tree),
        main,
    )
    .unwrap();
    assert!(
        inherited.contains("built from the checkout /trees/t1"),
        "{inherited}"
    );
}

#[test]
fn a_runs_copy_and_a_build_in_a_linked_worktree_or_on_purpose_are_not_the_main_checkouts_code() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    std::fs::create_dir(&main).unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@localhost",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "first",
        ],
        &["worktree", "add", "-q", ".wf/work/t1"],
    ] {
        let made = Command::new("git").args(args).current_dir(&main).status();
        assert!(made.unwrap().success(), "{args:?}");
    }
    let is_mains = |built: &str| {
        let exe = main.join(built);
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        is_built_where_the_main_checkout_builds(&exe, &main.join(".wf"))
    };
    assert!(is_mains("target/release/gbaa-factory"));
    assert!(!is_mains(".wf/run/0af1/gbaa-factory"));
    assert!(!is_mains(".wf/work/t1/target/release/gbaa-factory"));
    assert!(!is_mains(".git/wf-build/on-purpose/release/gbaa-factory"));
}

#[test]
fn up_run_without_the_shim_refuses_a_build_under_a_worktree_but_not_from_main_or_elsewhere() {
    let main = Path::new("/repo");
    let tree = Path::new("/trees/t1");
    let refused = a_worktrees_build(
        Path::new("/trees/t1/target/release/gbaa-factory"),
        None,
        Some(tree),
        main,
    )
    .unwrap();
    assert!(
        refused.contains("run up from the main checkout /repo"),
        "{refused}"
    );
    assert_eq!(
        a_worktrees_build(
            Path::new("/repo/target/release/gbaa-factory"),
            None,
            Some(main),
            main
        ),
        None
    );
    assert_eq!(
        a_worktrees_build(
            Path::new("/home/x/.cargo/bin/gbaa-factory"),
            None,
            Some(tree),
            main
        ),
        None
    );
    assert_eq!(
        a_worktrees_build(Path::new("/trees/t1/target/gbaa"), None, None, main),
        None
    );
}

#[test]
fn mcp_install_writes_through_a_linked_mcp_json() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    let kept = dir.path().join("kept.json");
    std::fs::write(&kept, "{}").unwrap();
    std::os::unix::fs::symlink(&kept, dir.path().join(MCP_JSON)).unwrap();
    gbaa().write_mcp_json(dir.path()).unwrap();
    assert!(dir.path().join(MCP_JSON).is_symlink());
    assert!(
        std::fs::read_to_string(&kept)
            .unwrap()
            .contains("harness/mcp.sh")
    );
}

const MAIN: &str = "a main";

fn git_in(checkout: &Path, args: &[&str]) {
    let ran = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(checkout)
        .status()
        .unwrap();
    assert!(ran.success(), "git {args:?}");
}

struct Launched {
    dir: tempfile::TempDir,
}

const OPENS: &str = "[ \"$1\" = job ] && exit 0";
const CANNOT_OPEN: &str = "[ \"$1\" = job ] && exit 1";
const FINDS_NO_STATE: &str = "[ \"$1\" = job ] && exit 4";

impl Launched {
    fn new() -> Launched {
        static SEEDED: MadeOnce = MadeOnce::new();
        Launched::made_once(&SEEDED, |main| {
            repo_with_manifest(main);
            gbaa().write_mcp_json(main).unwrap();
            git_in(main, &["add", "."]);
            git_in(main, &["commit", "-q", "-m", "seed"]);
        })
    }

    fn made_once(once: &MadeOnce, make: impl FnOnce(&Path)) -> Launched {
        let launched = Launched {
            dir: tempfile::tempdir().unwrap(),
        };
        once.put_in(launched.dir.path(), |dir| {
            let main = dir.join(MAIN);
            std::fs::create_dir_all(&main).unwrap();
            make(&main);
        })
        .unwrap();
        std::fs::create_dir_all(launched.dir.path().join("bin")).unwrap();
        os::write_program(
            launched.dir.path().join("bin/cargo"),
            format!(
                "#!/bin/sh\n\
                 dir='{}'\n\
                 echo \"$*\" >>\"$dir/cargo-ran\"\n\
                 [ \"$1\" = build ] || {{ [ -e \"$dir/no-state\" ] && exit 4; [ -e \"$dir/cannot-open\" ] || exit 0; echo 'the state is newer' >&2; exit 1; }}\n\
                 for tenth in $(seq 300); do [ -e \"$dir/may-end\" ] && break; sleep 0.1; done\n\
                 [ -e \"$dir/fails\" ] && {{ printf 'warning: \"made\" up\\nerror: no \"such\\\\\" crate\\n\\n' >&2; exit 101; }}\n\
                 mkdir -p target/release && cp \"$dir/server\" {RELEASE}\n",
                launched.dir.path().display()
            ),
        )
        .unwrap();
        os::write_program(
            launched.dir.path().join("server"),
            "#!/bin/sh\n[ \"$1\" = job ] && exit 0\nwhile read -r line; do echo \"$line\"; done <\"$3\"\nwhile read -r line; do echo \"$line\"; done\n",
        )
        .unwrap();
        launched
    }

    fn set(&self, name: &str) {
        std::fs::write(self.dir.path().join(name), "").unwrap();
    }

    fn cargo_ran(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("cargo-ran"))
            .unwrap_or_default()
            .lines()
            .map(|args| args.split(' ').next().unwrap_or_default().to_owned())
            .collect()
    }

    fn main(&self) -> std::path::PathBuf {
        self.dir.path().join(MAIN)
    }

    fn git(&self, args: &[&str]) {
        git_in(&self.main(), args);
    }

    fn built(&self, at: &str, probed: &str, minutes_ago: u64) {
        let path = self.main().join(at);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        os::write_program(
            &path,
            format!("#!/bin/sh\n{probed}\n[ \"$1\" = {FOR_ITS_RUN} ] && exit 1\nread -r line\ncase $0 in */.git/*) exit 1;; esac\necho \"{at} $* heard $line\"\n"),
        )
        .unwrap();
        let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(2_000_000_000)
            - std::time::Duration::from_secs(60 * minutes_ago);
        std::fs::File::open(&path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    fn launch(&self, checkout: &Path) -> std::process::Child {
        let path = format!(
            "{}:{}",
            self.dir.path().join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        self.launch_with(checkout, path.as_ref())
    }

    fn launch_with(&self, checkout: &Path, path: &std::ffi::OsStr) -> std::process::Child {
        let entry = gbaa().mcp_entry();
        Command::new(entry["command"].as_str().unwrap())
            .args(
                entry["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|arg| arg.as_str().unwrap()),
            )
            .current_dir(checkout)
            .env("PATH", path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn starts(&self, checkout: &Path) -> (String, String) {
        let mut child = self.launch(checkout);
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"hello\n").unwrap();
        let ran = child.wait_with_output().unwrap();
        (
            String::from_utf8(ran.stdout).unwrap(),
            String::from_utf8(ran.stderr).unwrap(),
        )
    }

    fn client(&self) -> Client {
        Client::of(self.launch(&self.main()))
    }

    fn files(&self) -> Vec<std::path::PathBuf> {
        let mut folders = vec![self.main()];
        let mut files = Vec::new();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path.clone());
                }
                files.push(path);
            }
        }
        files.sort();
        files
    }
}

struct Client {
    child: std::process::Child,
    from: mpsc::Receiver<std::io::Result<String>>,
}

impl Client {
    const PATIENCE: Duration = Duration::from_secs(30);

    fn of(mut child: std::process::Child) -> Client {
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (replies, from) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines() {
                if replies.send(line).is_err() {
                    break;
                }
            }
        });
        Client { child, from }
    }

    #[track_caller]
    fn send(&mut self, messages: &[Value]) {
        let lines: String = messages.iter().map(|sent| format!("{sent}\n")).collect();
        let mut stdin = self.child.stdin.take().unwrap();
        let (written, result) = mpsc::channel();
        std::thread::spawn(move || {
            let sent = stdin.write_all(lines.as_bytes());
            let _ = written.send(sent.map(|()| stdin));
        });
        self.child.stdin = Some(
            result
                .recv_timeout(Self::PATIENCE)
                .expect("waiting for the server to read the requests")
                .expect("writing requests to the server"),
        );
    }

    fn hear(&self, expected: &str) -> Value {
        self.hear_within(expected, Self::PATIENCE)
    }

    fn hear_within(&self, expected: &str, patience: Duration) -> Value {
        let line = match self.from.recv_timeout(patience) {
            Ok(Ok(line)) => line,
            Ok(Err(error)) => panic!("reading {expected}: {error}"),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("server closed stdout before {expected}")
            }
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("waited {patience:?} for {expected}"),
        };
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("expected {expected}, got {line:?}"))
    }

    fn ask(&mut self, id: i64, method: &str, params: Value) -> Value {
        self.send(&[request(id, method, params)]);
        let heard = self.hear(&format!("{method} reply to id {id}"));
        assert_eq!(heard["id"], id, "{heard}");
        heard["result"].clone()
    }

    fn initialize(&mut self) -> Value {
        self.ask(
            0,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "clientInfo": {"name": "id", "id": 7}}),
        )
    }

    fn hears_that_the_tools_changed(&mut self) {
        assert_eq!(
            self.hear("notifications/tools/list_changed"),
            json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
        );
    }

    fn closes(mut self) {
        drop(self.child.stdin.take());
        let status = self
            .child
            .wait_timeout(Self::PATIENCE)
            .unwrap()
            .expect("server did not exit after the client closed stdin");
        assert!(status.success(), "{status}");
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn request(id: i64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn echoing_client() -> Client {
    Client::of(
        Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    )
}

#[test]
fn the_client_drains_replies_while_sending_more_than_both_pipes_hold() {
    let mut client = echoing_client();
    let batch: Vec<_> = (0..4)
        .map(|id| request(id, "tools/list", json!({"padding": "x".repeat(128 * 1024)})))
        .collect();
    client.send(&batch);
    for sent in batch {
        assert_eq!(client.hear("echoed request"), sent);
    }
    client.closes();
}

#[test]
#[should_panic(expected = "waited 0ns for notifications/tools/list_changed")]
fn a_silent_server_fails_the_test_naming_the_missing_notification() {
    echoing_client().hear_within("notifications/tools/list_changed", Duration::ZERO);
}

const RUNS_COPY: &str = ".wf/run/0a/gbaa-factory";
const RELEASE: &str = "target/release/gbaa-factory";
const CRATES_RELEASE: &str = "harness/target/release/gbaa-factory";

#[test]
fn the_launcher_starts_a_runs_copy_or_a_release_build_without_cargo() {
    let launched = Launched::new();
    let heard = |at: &str| (format!("{at} mcp heard hello\n"), String::new());
    launched.built(RUNS_COPY, OPENS, 0);
    assert_eq!(launched.starts(&launched.main()), heard(RUNS_COPY));
    launched.built(RELEASE, OPENS, 2);
    assert_eq!(launched.starts(&launched.main()), heard(RELEASE));
    launched.built(CRATES_RELEASE, OPENS, 1);
    assert_eq!(launched.starts(&launched.main()), heard(CRATES_RELEASE));
}

fn two_folders_down(checkout: &Path) -> std::path::PathBuf {
    let below = checkout.join("packages/a package");
    std::fs::create_dir_all(&below).unwrap();
    below
}

#[test]
fn the_entry_serves_from_its_own_checkout_at_the_top_two_folders_down_and_in_a_worktree() {
    let launched = Launched::new();
    launched.git(&["worktree", "add", "-q", "-b", "tree", "../a tree"]);
    let tree = launched.dir.path().join("a tree");
    let serves_from_its_top = "[ \"$1\" = job ] && exit 0\npwd";
    let of_the_tree = "../a tree/target/release/gbaa-factory";
    launched.built(RELEASE, serves_from_its_top, 0);
    launched.built(of_the_tree, serves_from_its_top, 9);
    for (checkout, build) in [(launched.main(), RELEASE), (tree, of_the_tree)] {
        let top = checkout.canonicalize().unwrap();
        for folder in [checkout.clone(), two_folders_down(&checkout)] {
            assert_eq!(
                launched.starts(&folder),
                (
                    format!("{}\n{build} mcp heard hello\n", top.display()),
                    String::new()
                ),
                "{}",
                folder.display()
            );
        }
    }
}

#[test]
fn a_session_and_the_shim_in_a_submodule_find_the_factory_of_its_superproject() {
    let launched = Launched::new();
    let main = launched.main().canonicalize().unwrap();
    let bin = launched.dir.path().join("bin");
    gbaa().install_shim(&bin, None).unwrap();
    let shim = |at: &Path| {
        Command::new(bin.join("gbaa"))
            .args(["--running", "status"])
            .current_dir(at)
            .output()
            .unwrap()
    };
    git_in(&main, &["init", "-q", "module"]);
    let module = main.join("module");
    git_in(&module, &["commit", "-qm", "seed", "--allow-empty"]);
    git_in(
        &main,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            "./module",
            "module",
        ],
    );
    launched.built(RUNS_COPY, "[ \"$1\" = job ] && exit 0\npwd", 0);
    let from = two_folders_down(&module);
    assert_eq!(
        launched.starts(&from),
        (
            format!("{}\n{RUNS_COPY} mcp heard hello\n", main.display()),
            String::new()
        )
    );
    let ran = shim(&from);
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(
        String::from_utf8_lossy(&ran.stdout),
        format!("{}\n{RUNS_COPY} status heard \n", from.display())
    );
    assert!(
        String::from_utf8_lossy(&ran.stderr).contains(main.to_str().unwrap()),
        "{ran:?}"
    );
    assert!(!module.join(".wf").exists());
    git_in(&main, &["submodule", "absorbgitdirs", "module"]);
    std::fs::create_dir(module.join("harness")).unwrap();
    std::fs::write(module.join("harness/Cargo.toml"), "").unwrap();
    launched.built(&format!("module/{RUNS_COPY}"), OPENS, 0);
    let local = shim(&from);
    assert!(local.status.success(), "{local:?}");
    assert_eq!(
        String::from_utf8(local.stdout).unwrap(),
        format!("module/{RUNS_COPY} status heard \n")
    );
    std::fs::remove_file(module.join("harness/Cargo.toml")).unwrap();
    std::fs::remove_file(main.join("harness/Cargo.toml")).unwrap();
    let refused = shim(&from);
    let why = String::from_utf8(refused.stderr).unwrap();
    assert!(!refused.status.success());
    assert!(
        why.contains(&format!("{}, {}", module.display(), main.display())),
        "{why}"
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds behind flock and setsid, which macOS lacks"
)]
fn a_session_two_folders_down_with_no_build_gets_one_made_at_the_top() {
    let launched = Launched::new();
    let below = two_folders_down(&launched.main());
    let mut client = Client::of(launched.launch(&below));
    client.initialize();
    launched.set("may-end");
    client.hears_that_the_tools_changed();
    let listed = request(1, "tools/list", json!({}));
    client.send(std::slice::from_ref(&listed));
    assert_eq!(client.hear("tools/list reply"), listed);
    client.closes();
    assert!(launched.main().join(RELEASE).exists());
    assert_eq!(std::fs::read_dir(below).unwrap().count(), 0);
}

#[test]
fn the_launcher_works_at_its_checkouts_top_whatever_folder_it_is_started_in() {
    let launched = Launched::new();
    launched.built(RELEASE, OPENS, 0);
    let main = launched.main();
    for (folder, launcher) in [
        (main.clone(), "harness/mcp.sh"),
        (main.join("harness"), "mcp.sh"),
        (launched.dir.path().join("bin"), "../a main/harness/mcp.sh"),
    ] {
        let mut child = Command::new("sh")
            .arg(launcher)
            .current_dir(folder)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"hello\n").unwrap();
        let ran = child.wait_with_output().unwrap();
        assert_eq!(
            String::from_utf8(ran.stdout).unwrap(),
            format!("{RELEASE} mcp heard hello\n"),
            "{launcher}"
        );
    }
}

#[test]
fn outside_a_git_checkout_the_entry_fails_with_one_line() {
    let launched = Launched::new();
    let ran = launched
        .launch(&launched.dir.path().join("bin"))
        .wait_with_output()
        .unwrap();
    assert!(!ran.status.success());
    assert_eq!(String::from_utf8(ran.stdout).unwrap(), "");
    assert_eq!(
        String::from_utf8(ran.stderr).unwrap(),
        "gbaa: its harness did not start: git finds no checkout around this folder\n"
    );
}

#[test]
fn the_launcher_starts_a_worktrees_own_build_though_the_main_checkouts_files_are_newer() {
    let launched = Launched::new();
    launched.built(RELEASE, OPENS, 1);
    launched.built(RUNS_COPY, OPENS, 0);
    launched.git(&["worktree", "add", "-q", "../tree"]);
    launched.built("../tree/target/release/gbaa-factory", OPENS, 9);
    let (said, cargo) = launched.starts(&launched.dir.path().join("tree"));
    assert_eq!(
        said,
        "../tree/target/release/gbaa-factory mcp heard hello\n"
    );
    assert_eq!(cargo, "");
}

#[test]
fn the_launcher_passes_over_a_build_that_cannot_open_the_state() {
    let launched = Launched::new();
    launched.built(RELEASE, CANNOT_OPEN, 0);
    launched.built(RUNS_COPY, OPENS, 1);
    let (said, _) = launched.starts(&launched.main());
    assert_eq!(said, format!("{RUNS_COPY} mcp heard hello\n"));
}

#[test]
fn the_launcher_starts_a_build_in_a_repository_with_no_state_yet() {
    assert!(FINDS_NO_STATE.ends_with(&format!("exit {}", crate::no_state::NO_STATE_EXIT)));
    let launched = Launched::new();
    launched.built(RELEASE, FINDS_NO_STATE, 0);
    let (said, _) = launched.starts(&launched.main());
    assert_eq!(said, format!("{RELEASE} mcp heard hello\n"));
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds behind flock and setsid, which macOS lacks"
)]
fn a_first_session_with_no_state_yet_gets_the_tools_of_the_build_made_for_it() {
    let launched = Launched::new();
    launched.set("no-state");
    launched.set("may-end");
    let mut client = launched.client();
    client.initialize();
    client.hears_that_the_tools_changed();
    let listed = request(1, "tools/list", json!({}));
    client.send(std::slice::from_ref(&listed));
    assert_eq!(client.hear("tools/list reply"), listed);
}

#[test]
fn a_server_is_replaced_from_the_same_builds_in_the_same_order_as_the_launcher_starts_one() {
    let launched = Launched::new();
    launched.git(&["worktree", "add", "-q", "../tree"]);
    let main = launched.main();
    let tree = launched.dir.path().join("tree");
    let older_copy = ".wf/run/0b/gbaa-factory";
    launched.built("../tree/target/release/gbaa-factory", OPENS, 9);
    launched.built(RELEASE, OPENS, 5);
    launched.built(CRATES_RELEASE, OPENS, 4);
    launched.built(older_copy, OPENS, 3);
    launched.built(RUNS_COPY, OPENS, 0);
    let state = main.join(".wf");
    let of_main = [CRATES_RELEASE, RELEASE, RUNS_COPY, older_copy].map(|at| main.join(at));
    assert_eq!(
        gbaa().builds_in_the_launchers_order(Some(&main), Some(&main), &state),
        of_main
    );
    let from_the_tree = gbaa().builds_in_the_launchers_order(Some(&tree), Some(&main), &state);
    assert_eq!(from_the_tree[0], tree.join(RELEASE));
    assert_eq!(from_the_tree[1..], of_main);
}

#[test]
fn the_launcher_starts_the_main_checkouts_build_from_a_worktree_with_none() {
    let launched = Launched::new();
    launched.built(RELEASE, OPENS, 0);
    launched.git(&["worktree", "add", "-q", "../tree"]);
    let (said, cargo) = launched.starts(&launched.dir.path().join("tree"));
    assert_eq!(said, format!("{RELEASE} mcp heard hello\n"));
    assert_eq!(cargo, "");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds behind flock and setsid, which macOS lacks"
)]
fn a_session_is_answered_while_its_factory_builds_and_the_server_then_gets_every_later_request() {
    let launched = Launched::new();
    let mut client = launched.client();
    let started = client.initialize();
    assert_eq!(started["protocolVersion"], "2025-06-18");
    assert_eq!(started["serverInfo"]["name"], "gbaa");
    assert_eq!(started["capabilities"]["tools"]["listChanged"], true);
    let told = started["instructions"].as_str().unwrap();
    assert!(told.contains("is being built"), "{told}");
    assert!(!launched.main().join(RELEASE).exists());

    client.send(&[
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({
            "params": {"arguments": {"id": 9, "method": "a\\\"}{"}, "name": "take"},
            "method": "tools/call",
            "id": "a \"quoted\" * id",
        }),
        request(2, "tools/list", json!({})),
        request(3, "resources/list", json!({})),
    ]);
    let called = client.hear("tools/call reply");
    assert_eq!(called["id"], "a \"quoted\" * id");
    assert_eq!(called["result"]["isError"], true, "{called}");
    assert_eq!(
        client.hear("tools/list reply")["result"],
        json!({"tools": []})
    );
    assert_eq!(
        client.hear("resources/list reply")["error"]["code"],
        crate::mcp::METHOD_NOT_FOUND
    );
    assert_eq!(client.ask(4, "ping", json!({})), json!({}));

    launched.set("may-end");
    client.hears_that_the_tools_changed();
    let sent: Vec<Value> = (5..60)
        .map(|id| request(id, "tools/list", json!({"padding": "\\ ".repeat(200)})))
        .collect();
    client.send(&sent);
    for later in sent {
        assert_eq!(
            client.hear(&format!("tools/list reply to id {}", later["id"])),
            later
        );
    }
    client.closes();
    assert_eq!(launched.cargo_ran(), ["build", "run"]);
}

#[test]
fn with_no_build_and_no_cargo_a_session_hears_what_is_missing_and_the_next_start_with_a_build_is_the_server()
 {
    let launched = Launched::new();
    let path = a_path_with_only(
        launched.dir.path(),
        &["sh", "git", "dirname", "ls", "awk", "rm"],
    );
    let before = launched.files();
    for version in ["2024-11-05", "2025-06-18", "2099-01-01"] {
        let mut client = Client::of(launched.launch_with(&launched.main(), path.as_ref()));
        client.send(&[
            json!({
                "jsonrpc": "2.0",
                "id": "first \"one\"",
                "method": "initialize",
                "params": {"protocolVersion": version, "capabilities": {}},
            }),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            request(7, "tools/list", json!({})),
            request(8, "resources/list", json!({})),
        ]);
        let started = client.hear("initialize reply");
        assert_eq!(started["id"], "first \"one\"");
        assert_eq!(started["result"]["protocolVersion"], version);
        let told = started["result"]["instructions"].as_str().unwrap();
        for part in [
            "This repository has a harness, gbaa,",
            "checks, jobs, guides and guards",
            "no cargo on the PATH",
            "Ask the person first",
            "install a Rust toolchain with `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y`",
        ] {
            assert!(told.contains(part), "{part}: {told}");
        }
        assert!(told.split(". ").count() <= 3, "{told}");
        assert_eq!(
            client.hear("tools/list reply"),
            json!({"jsonrpc": "2.0", "id": 7, "result": {"tools": []}})
        );
        let refused = client.hear("resources/list reply");
        assert_eq!(refused["id"], 8);
        assert_eq!(refused["error"]["code"], crate::mcp::METHOD_NOT_FOUND);
        client.closes();
    }
    assert_eq!(launched.files(), before);
    assert_eq!(launched.cargo_ran(), Vec::<String>::new());

    launched.built(RELEASE, OPENS, 0);
    let mut child = launched.launch_with(&launched.main(), path.as_ref());
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"hello\n").unwrap();
    let ran = child.wait_with_output().unwrap();
    assert_eq!(
        String::from_utf8(ran.stdout).unwrap(),
        format!("{RELEASE} mcp heard hello\n")
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds behind flock and setsid, which macOS lacks"
)]
fn a_failed_build_leaves_a_server_that_says_why_and_builds_again_when_asked() {
    let launched = Launched::new();
    launched.set("fails");
    launched.set("may-end");
    let mut client = launched.client();
    client.initialize();
    client.hears_that_the_tools_changed();
    let tools = client.ask(1, "tools/list", json!({}))["tools"].clone();
    assert_eq!(tools.as_array().unwrap().len(), 1, "{tools}");
    let told = tools[0]["description"].as_str().unwrap();
    for part in [
        "The last line of the error is: error: no \"such\\\" crate.",
        "Run `cargo build --release --manifest-path harness/Cargo.toml --bin gbaa-factory`",
        "wf-build/log",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    let other = client.ask(2, "tools/call", json!({"name": "take"}));
    assert_eq!(other["isError"], true);
    assert!(
        other["content"][0]["text"].as_str().unwrap().contains(told),
        "{other}"
    );

    std::fs::remove_file(launched.dir.path().join("fails")).unwrap();
    let again = client.ask(3, "tools/call", json!({"name": tools[0]["name"]}));
    assert_eq!(again["isError"], false, "{again}");
    client.hears_that_the_tools_changed();
    let listed = request(4, "tools/list", json!({}));
    client.send(std::slice::from_ref(&listed));
    assert_eq!(client.hear("tools/list reply"), listed);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds behind flock and setsid, which macOS lacks"
)]
fn a_build_that_cannot_open_the_state_is_a_failed_one_that_says_why() {
    let launched = Launched::new();
    launched.set("cannot-open");
    launched.set("may-end");
    let mut client = launched.client();
    client.initialize();
    client.hears_that_the_tools_changed();
    let listed = client.ask(1, "tools/list", json!({}));
    let told = listed["tools"][0]["description"].as_str().unwrap();
    assert!(told.contains("the state is newer"), "{told}");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds behind flock and setsid, which macOS lacks"
)]
fn two_sessions_opened_together_run_one_build_and_both_hear_how_it_ended() {
    for fails in [false, true] {
        let launched = Launched::new();
        if fails {
            launched.set("fails");
        }
        let mut clients = [launched.client(), launched.client()];
        for client in &mut clients {
            client.initialize();
        }
        launched.set("may-end");
        for client in &mut clients {
            client.hears_that_the_tools_changed();
            let listed = request(1, "tools/list", json!({}));
            client.send(std::slice::from_ref(&listed));
            let heard = client.hear("tools/list reply");
            assert_eq!(heard != listed, fails, "{heard}");
        }
        let builds = launched
            .cargo_ran()
            .iter()
            .filter(|ran| *ran == "build")
            .count();
        assert_eq!(builds, 1, "fails: {fails}");
    }
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "builds behind flock and setsid, which macOS lacks"
)]
fn the_build_goes_on_when_the_client_closes() {
    let launched = Launched::new();
    let mut client = launched.client();
    client.initialize();
    client.closes();
    launched.set("may-end");
    let release = launched.main().join(RELEASE);
    for _ in 0..300 {
        if release.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("the build stopped with its client");
}

#[test]
fn the_launcher_has_no_blank_left_and_holds_every_transition_of_its_machine() {
    use machines::Machine;
    let launcher = gbaa().launcher();
    let blank = launcher.split('@').skip(1).step_by(2).find(|between| {
        !between.is_empty() && between.chars().all(|c| c.is_ascii_uppercase() || c == '_')
    });
    assert_eq!(blank, None, "fill it in Install::launcher");
    for (from, event, to) in machines::stand_in::State::TABLE {
        assert!(launcher.contains(&format!("'{from} {event}') state={to} ;;")));
    }
}

#[test]
fn a_missing_or_changed_launcher_is_drift_that_mcp_install_mends() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    gbaa().write_mcp_json(dir.path()).unwrap();
    let launcher = dir.path().join("harness/mcp.sh");
    let found = || gbaa().mcp_json_drift(dir.path()).map(|drift| drift.found);
    assert_eq!(found(), None);
    std::fs::remove_file(&launcher).unwrap();
    assert_eq!(found(), Some(Found::OtherLauncher));
    let mended = gbaa().write_mcp_json(dir.path()).unwrap();
    assert_eq!(mended.done, Written::Updated);
    assert_eq!(found(), None);
    std::fs::write(&launcher, "echo mine\n").unwrap();
    assert_eq!(found(), Some(Found::OtherLauncher));
    let refused = gbaa().write_mcp_json(dir.path()).unwrap_err();
    assert!(refused.to_string().contains("move it away"), "{refused}");
}

#[test]
fn this_repos_own_mcp_json_and_launcher_are_the_ones_install_writes() {
    let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let own = Install::new("wfactory", "crates/harness/Cargo.toml", "wfactory").unwrap();
    assert_eq!(
        own.mcp_json_drift(&top).map(|drift| drift.line()),
        None,
        "run cargo run --bin wfactory -- mcp --install and commit what it writes"
    );
    assert!(
        own.codex_drift(&top).is_none() && top.join(super::codex_entry::CODEX_CONFIG).is_file(),
        "run cargo run --bin wfactory -- mcp --install --app codex and commit what it writes"
    );
    for planned in [
        own.claude_hooks().plan(&top).unwrap(),
        own.codex_hooks().plan(&top).unwrap(),
        own.plan_launcher(&top, super::Which::Hook).unwrap(),
    ] {
        assert_eq!(
            planned.done,
            Written::Unchanged,
            "{}: run cargo run --bin wfactory -- mcp --install and commit what it writes",
            planned.path.display()
        );
    }
}

#[test]
fn a_server_says_when_its_commits_code_is_not_the_checkouts() {
    let launched = Launched::new();
    let main = launched.main();
    let said = |revision: &str| gbaa().other_code_than(&main, revision, &main.join(RELEASE));
    std::fs::write(main.join("notes.md"), "words\n").unwrap();
    launched.git(&["add", "."]);
    launched.git(&["commit", "-q", "-m", "words only"]);
    assert_eq!(said("HEAD^"), None);
    std::fs::write(main.join("harness/Cargo.toml"), "[package]\n").unwrap();
    let differs = said("HEAD").unwrap();
    assert!(differs.contains("differs from it"), "{differs}");
    assert!(
        differs.contains("cargo build --release --manifest-path harness/Cargo.toml"),
        "{differs}"
    );
}

#[test]
fn a_server_of_another_repo_goes_by_where_and_when_it_was_built() {
    let launched = Launched::new();
    let main = launched.main();
    let tree = launched.dir.path().join("tree");
    let release = main.join(RELEASE);
    let said =
        |checkout: &Path, exe: &Path| gbaa().other_code_than(checkout, "a commit of wf's", exe);
    let written = |file: &Path, minute: u64| {
        std::fs::File::open(file)
            .unwrap()
            .set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000 + 60 * minute),
            )
            .unwrap();
    };
    let late = |said: Option<String>| {
        said.unwrap()
            .contains("written after this server was built")
    };
    launched.built(RELEASE, OPENS, 0);
    written(&release, 1);
    written(&main.join("harness/Cargo.toml"), 0);
    launched.git(&["worktree", "add", "-q", "../tree"]);
    assert_eq!(said(&main, &release), None);
    assert_eq!(
        said(&tree, &release),
        None,
        "a new worktree's files are newer than the build of the same code"
    );

    written(&main.join("harness/Cargo.toml"), 2);
    assert!(late(said(&main, &release)));
    assert!(late(said(&tree, &release)));
    written(&main.join("harness/Cargo.toml"), 0);

    std::fs::write(tree.join("harness/Cargo.toml"), "[package]\n").unwrap();
    written(&tree.join("harness/Cargo.toml"), 0);
    let elsewhere = said(&tree, &release).unwrap();
    assert!(
        elsewhere.contains("differs from the main checkout's"),
        "{elsewhere}"
    );
    let own = "../tree/target/release/gbaa-factory";
    launched.built(own, OPENS, 0);
    assert_eq!(said(&tree, &tree.join(RELEASE)), None);
}

const FROM_BEFORE_HOOKS: &str = "[ \"$1\" = hook ] && { echo unknown command >&2; exit 2; }";
const HAS_HOOKS: &str = "";

impl Launched {
    fn hooked(&self, checkout: &Path, from: &Path, submit: Option<&str>) -> String {
        self.hooked_as(&gbaa().claude_hook(), checkout, from, submit)
    }

    fn hooked_by_codex(&self, from: &Path, submit: Option<&str>) -> String {
        self.hooked_as(&gbaa().codex_hook(), Path::new("/nowhere"), from, submit)
    }

    fn hooked_as(
        &self,
        hook: &Value,
        checkout: &Path,
        from: &Path,
        submit: Option<&str>,
    ) -> String {
        let cargo_ran = self.dir.path().join("cargo-ran");
        os::write_program(
            self.dir.path().join("bin/cargo"),
            format!("#!/bin/sh\necho \"$*\" >>'{}'\n", cargo_ran.display()),
        )
        .unwrap();
        let mut command = Command::new("sh");
        command
            .args(["-c", hook["command"].as_str().unwrap()])
            .current_dir(from)
            .env("CLAUDE_PROJECT_DIR", checkout)
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.dir.path().join("bin").display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .env_remove("WF_SUBMIT")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(submit) = submit {
            command.env("WF_SUBMIT", submit);
        }
        let mut child = command.spawn().unwrap();
        let _ = std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"hello\n");
        let ran = child.wait_with_output().unwrap();
        assert_eq!(ran.status.code(), Some(0), "{ran:?}");
        assert!(!cargo_ran.exists(), "a hook started cargo");
        String::from_utf8(ran.stdout).unwrap()
    }
}

#[test]
fn a_hook_finds_its_checkouts_build_from_any_folder_and_builds_none() {
    let launched = Launched::new();
    let main = launched.main();
    let outside = launched.dir.path().join("bin");
    let tree = launched.dir.path().join("tree");
    launched.git(&["worktree", "add", "-q", "../tree"]);
    let heard = |at: &str| format!("{at} hook claude-code heard hello\n");
    let from_everywhere = |checkout: &Path| {
        let said = [&main, &main.join("harness"), &outside, &tree]
            .map(|from| launched.hooked(checkout, from, None));
        assert!(said.iter().all(|one| *one == said[0]), "{said:?}");
        said[0].clone()
    };
    let from_outside = |checkout: &Path| launched.hooked(checkout, &outside, None);
    assert_eq!(from_outside(&main), "");
    launched.built(RELEASE, FROM_BEFORE_HOOKS, 0);
    assert_eq!(from_outside(&main), "");
    launched.built(RUNS_COPY, HAS_HOOKS, 5);
    assert_eq!(from_everywhere(&main), heard(RUNS_COPY));
    launched.built(RELEASE, HAS_HOOKS, 0);
    assert_eq!(from_outside(&tree), heard(RELEASE));
    let own = "../tree/target/release/gbaa-factory";
    launched.built(own, HAS_HOOKS, 9);
    assert_eq!(from_everywhere(&tree), heard(own));
    assert_eq!(from_outside(&main), heard(RELEASE));
}

#[test]
fn a_hook_goes_on_to_a_build_that_opens_the_state_and_with_none_the_first_answers_after_all() {
    const PASSES: &str = "[ -z \"$WF_HOOK_MAY_PASS\" ] || exit 76";
    let launched = Launched::new();
    let main = launched.main();
    let heard = |at: &str| format!("{at} hook claude-code heard hello\n");
    launched.built(RELEASE, PASSES, 0);
    launched.built(RUNS_COPY, PASSES, 5);
    assert_eq!(launched.hooked(&main, &main, None), heard(RELEASE));
    launched.built(CRATES_RELEASE, FROM_BEFORE_HOOKS, 0);
    launched.built(RELEASE, PASSES, 3);
    assert_eq!(launched.hooked(&main, &main, None), heard(RELEASE));
    launched.built(RUNS_COPY, HAS_HOOKS, 5);
    assert_eq!(launched.hooked(&main, &main, None), heard(RUNS_COPY));
}

#[test]
fn a_hook_in_a_lanes_session_asks_only_the_runs_own_program() {
    let launched = Launched::new();
    let main = launched.main();
    launched.built(RELEASE, HAS_HOOKS, 0);
    let submit =
        |at: &str| lane::shell_join(&[main.join(at).display().to_string(), String::from("submit")]);
    launched.built("the run's/factory", HAS_HOOKS, 9);
    assert_eq!(
        launched.hooked(&main, &main, Some(&submit("the run's/factory"))),
        "the run's/factory hook claude-code heard hello\n"
    );
    launched.built("old/factory", FROM_BEFORE_HOOKS, 9);
    for submit in [submit("old/factory"), submit("gone"), String::from("'")] {
        assert_eq!(launched.hooked(&main, &main, Some(&submit)), "", "{submit}");
    }
}

#[test]
fn a_hook_launcher_that_is_gone_or_in_conflict_refuses_no_call() {
    let launched = Launched::new();
    let main = launched.main();
    let launcher = main.join("harness/hook.sh");
    std::fs::write(&launcher, "<<<<<<< HEAD\nif then\n").unwrap();
    assert_eq!(launched.hooked(&main, &main, None), "");
    std::fs::remove_file(&launcher).unwrap();
    assert_eq!(launched.hooked(&main, &main, None), "");
}

#[test]
fn a_codex_hook_finds_the_build_from_the_folder_codex_is_in_and_says_nothing_as_json() {
    let launched = Launched::new();
    let main = launched.main();
    let below = main.join("harness");
    let outside = launched.dir.path().join("bin");
    let nothing = "{}\n";
    assert_eq!(launched.hooked_by_codex(&below, None), nothing);
    launched.built(RELEASE, FROM_BEFORE_HOOKS, 0);
    assert_eq!(launched.hooked_by_codex(&below, None), nothing);
    launched.built(RELEASE, HAS_HOOKS, 0);
    let heard = format!("{RELEASE} hook codex heard hello\n");
    for from in [&main, &below] {
        assert_eq!(launched.hooked_by_codex(from, None), heard);
    }
    assert_eq!(launched.hooked_by_codex(&outside, None), nothing);
    assert_eq!(launched.hooked_by_codex(&main, Some("gone")), nothing);
    let launcher = main.join("harness/hook.sh");
    std::fs::write(&launcher, "<<<<<<< HEAD\nif then\n").unwrap();
    assert_eq!(launched.hooked_by_codex(&main, None), nothing);
    std::fs::remove_file(&launcher).unwrap();
    assert_eq!(launched.hooked_by_codex(&main, None), nothing);
}

#[test]
fn copilot_which_sets_no_project_folder_finds_the_build_through_claude_codes_hook() {
    let launched = Launched::new();
    let main = launched.main();
    launched.built(RELEASE, HAS_HOOKS, 0);
    let hook = gbaa().claude_hook();
    for from in [&main, &main.join("harness")] {
        assert_eq!(
            launched.hooked_as(&hook, Path::new(""), from, None),
            format!("{RELEASE} hook claude-code heard hello\n")
        );
    }
    let outside = launched.dir.path().join("bin");
    assert_eq!(launched.hooked_as(&hook, Path::new(""), &outside, None), "");
}

#[test]
fn with_no_build_an_old_one_a_crash_or_no_launcher_every_apps_call_goes_through() {
    const CRASHES: [&str; 3] = ["echo half; exit 101", "echo half; kill -SEGV $$", "exit 2"];
    let install = gbaa();
    for (hook, from_nothing, from_no_launcher) in [
        (install.claude_hook(), "", ""),
        (install.codex_hook(), "{}\n", "{}\n"),
        (install.cursor_hook(), "", ""),
        (install.gemini_hook(), "", "{}\n"),
    ] {
        let launched = Launched::new();
        let main = launched.main();
        let said = || launched.hooked_as(&hook, Path::new(""), &main, None);
        assert_eq!(said(), from_nothing, "{hook} with no build");
        for unfit in [FROM_BEFORE_HOOKS].into_iter().chain(CRASHES) {
            launched.built(RELEASE, unfit, 0);
            assert_eq!(
                said(),
                from_nothing,
                "{hook} with a build that runs {unfit}"
            );
        }
        std::fs::remove_file(main.join("harness/hook.sh")).unwrap();
        assert_eq!(said(), from_no_launcher, "{hook} with no launcher");
    }
}

fn codex_hooks_done(installed: &super::McpInstalled) -> Option<Written> {
    installed.codex_hooks.as_ref().map(|hooks| hooks.done)
}

#[test]
fn the_codex_definition_is_the_same_everywhere_since_a_change_asks_every_person_again() {
    let hook = r#"sh "$(git rev-parse --show-toplevel)/harness/hook.sh" codex || echo '{}'"#;
    let group = json!([{"hooks": [{"type": "command", "command": hook}]}]);
    let at_the_end = json!([{"hooks": [{"type": "command", "command": hook, "timeout": 3}]}]);
    let written = [(); 2].map(|()| {
        let dir = tempfile::tempdir().unwrap();
        repo_with_manifest(dir.path());
        let installed = gbaa().write_mcp_json(dir.path()).unwrap();
        assert_eq!(codex_hooks_done(&installed), Some(Written::Added));
        let again = gbaa().write_mcp_json(dir.path()).unwrap();
        assert_eq!(codex_hooks_done(&again), Some(Written::Unchanged));
        for said in [installed.human(), again.human()] {
            for step in [CODEX_HOOKS, "whether to trust the folder", "/hooks"] {
                assert!(said.contains(step), "say {step}: {said}");
            }
        }
        std::fs::read_to_string(dir.path().join(CODEX_HOOKS)).unwrap()
    });
    assert_eq!(written[0], written[1]);
    assert_eq!(
        serde_json::from_str::<Value>(&written[0]).unwrap(),
        json!({"hooks": {
            "SessionStart": group,
            "UserPromptSubmit": group,
            "PreToolUse": group,
            "PostToolUse": group,
            "Stop": group,
            "SessionEnd": at_the_end,
        }}),
        "Codex keeps each person's approval by the hash of this definition: put what changes in hook_launcher.sh, and change the definition only when every person should be asked again"
    );
}

#[test]
fn someone_elses_codex_hooks_stay_and_a_file_that_cannot_take_wfs_leaves_every_file_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    let hooks = dir.path().join(CODEX_HOOKS);
    std::fs::create_dir_all(hooks.parent().unwrap()).unwrap();
    std::fs::write(&hooks, r#"{"hooks": []}"#).unwrap();
    let why = gbaa().write_mcp_json(dir.path()).unwrap_err().to_string();
    assert!(why.contains("mcp --install leaves it"), "{why}");
    assert!(!dir.path().join(MCP_JSON).exists());
    let theirs = json!({"matcher": "Bash", "hooks": [{"type": "command", "command": "mine"}]});
    let given = json!({"description": "ours", "hooks": {"PreToolUse": [theirs]}});
    std::fs::write(&hooks, given.to_string()).unwrap();
    let installed = gbaa().write_mcp_json(dir.path()).unwrap();
    assert_eq!(codex_hooks_done(&installed), Some(Written::Added));
    let written: Value = serde_json::from_slice(&std::fs::read(&hooks).unwrap()).unwrap();
    assert_eq!(written["description"], "ours");
    assert_eq!(
        written["hooks"]["PreToolUse"],
        json!([theirs, {"hooks": [gbaa().codex_hook()]}])
    );
}

#[test]
fn installing_hooks_keeps_everyone_elses_and_a_second_time_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    let settings = dir.path().join(CLAUDE_SETTINGS);
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let theirs = json!({"type": "command", "command": "sh \"$CLAUDE_PROJECT_DIR\"/mine/hook.sh"});
    let own = gbaa().claude_hook();
    let older =
        json!({"type": "command", "command": "\"$CLAUDE_PROJECT_DIR\"/harness/hook.sh old"});
    let given = json!({
        "model": "opus",
        "hooks": {
            "Notification": [{"hooks": [theirs]}],
            "Stop": [{"hooks": [older, theirs]}, {"hooks": [older]}],
            "PreToolUse": [{"matcher": "Bash", "hooks": [theirs]}],
        }
    });
    std::fs::write(&settings, given.to_string()).unwrap();
    let installed = gbaa().write_mcp_json(dir.path()).unwrap();
    assert_eq!(installed.hooks.done, Written::Updated);
    let said = installed.human();
    for carried in ["on_hook", "guard", "start_line"] {
        assert!(
            said.contains(carried),
            "Name each thing the hooks carry, {carried} too: {said}"
        );
    }
    let text = std::fs::read_to_string(&settings).unwrap();
    assert!(!text.contains(&dir.path().display().to_string()));
    let ours = json!({"hooks": [own]});
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({
            "model": "opus",
            "hooks": {
                "Notification": [{"hooks": [theirs]}],
                "Stop": [{"hooks": [theirs]}, ours],
                "PreToolUse": [{"matcher": "Bash", "hooks": [theirs]}, ours],
                "SessionStart": [ours],
                "UserPromptSubmit": [ours],
                "PostToolUse": [ours],
                "PostToolUseFailure": [ours],
                "SessionEnd": [ours],
            }
        })
    );
    let again = gbaa().write_mcp_json(dir.path()).unwrap();
    assert_eq!(
        (again.done, again.hooks.done),
        (Written::Unchanged, Written::Unchanged)
    );
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), text);
}

#[test]
fn settings_that_cannot_take_hooks_or_a_hook_sh_of_someone_elses_leave_every_file_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    let settings = dir.path().join(CLAUDE_SETTINGS);
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let refused = || {
        let why = gbaa().write_mcp_json(dir.path()).unwrap_err().to_string();
        assert!(why.contains("mcp --install leaves it"), "{why}");
        assert!(!dir.path().join(MCP_JSON).exists());
    };
    for held in [
        "{ nope",
        "[]",
        r#"{"hooks": []}"#,
        r#"{"hooks": {"Stop": {}}}"#,
    ] {
        std::fs::write(&settings, held).unwrap();
        refused();
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), held);
    }
    std::fs::remove_file(&settings).unwrap();
    std::fs::write(dir.path().join("harness/hook.sh"), "echo mine\n").unwrap();
    refused();
    assert!(!settings.exists());
}
