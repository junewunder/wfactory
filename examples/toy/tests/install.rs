#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use test_services::{command_in_world, write_cp_of_a_mac};

const PATH: &str = "/usr/bin:/bin";

fn toy(dir: &Path, home: &Path, args: &[&str]) -> Output {
    toy_on(PATH, dir, home, args)
}

fn toy_on(path: &str, dir: &Path, home: &Path, args: &[&str]) -> Output {
    command(path, dir, home, args)
        .env("WF_STATE_DIR", home.join("state"))
        .output()
        .unwrap()
}

fn command(path: &str, dir: &Path, home: &Path, args: &[&str]) -> Command {
    let mut toy = command_in_world(env!("CARGO_BIN_EXE_toy"), home);
    toy.args(args)
        .current_dir(dir)
        .env("HOME", home)
        .env_remove("CODEX_HOME")
        .env("PATH", path)
        .env_remove("WF_UNIT")
        .env_remove("WF_ATTEMPT")
        .env_remove("WF_EFFECT");
    toy
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn checkout(dir: &Path) {
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap()
            .success()
    );
    std::fs::create_dir_all(dir.join("examples/toy")).unwrap();
    std::fs::write(dir.join("examples/toy/Cargo.toml"), "").unwrap();
}

fn make_an_empty_state(home: &Path) {
    let state = home.join("state");
    std::fs::create_dir(&state).unwrap();
    drop(store::Store::open(&state.join("state.db"), uuid::Uuid::now_v7()).unwrap());
}

#[test]
fn install_and_status_warn_once_on_a_mac_only_for_the_folder_holding_state() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path();
    let repo = home.join("Documents/repo");
    std::fs::create_dir_all(&repo).unwrap();
    checkout(&repo);
    let link = home.join("checkout");
    std::os::unix::fs::symlink(&repo, &link).unwrap();
    for args in [
        &["mcp", "--install"][..],
        &["install"],
        &["status"],
        &["status", "--json"],
    ] {
        for outside in [false, true] {
            let ran = if outside {
                toy(&link, home, args)
            } else {
                command(PATH, &link, home, args).output().unwrap()
            };
            let text = said(&ran);
            assert!(ran.status.success(), "{args:?}: {text}");
            let warns = cfg!(target_os = "macos") && !outside;
            assert_eq!(
                text.matches("move the checkout or set WF_STATE_DIR")
                    .count(),
                usize::from(warns),
                "{args:?}, outside {outside}: {text}"
            );
            if args.contains(&"--json") {
                let json: Value = serde_json::from_slice(&ran.stdout).unwrap();
                let warning = json.get("state_dir_warning");
                assert_eq!(warning.is_some(), warns, "{json}");
                if let Some(line) = warning {
                    assert!(line.as_str().unwrap().contains("ssh"), "{line}");
                }
            }
        }
    }
}

#[test]
fn install_puts_a_shim_naming_the_toys_manifest_and_binary_in_local_bin() {
    let home = tempfile::tempdir().unwrap();
    let installed = toy(home.path(), home.path(), &["install"]);
    assert!(installed.status.success(), "{}", said(&installed));
    assert!(
        said(&installed).contains("is not on your PATH"),
        "{}",
        said(&installed)
    );
    let shim = std::fs::read_to_string(home.path().join(".local/bin/toy")).unwrap();
    assert!(
        shim.contains(
            "exec cargo run -q --release --manifest-path \"$top/examples/toy/Cargo.toml\" --bin toy -- \"$@\""
        ),
        "{shim}"
    );
    let again = toy(home.path(), home.path(), &["install"]);
    assert!(said(&again).contains("nothing changed"), "{}", said(&again));
}

#[test]
fn status_names_mcp_install_until_it_has_written_the_wf_entry() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    checkout(&repo);
    make_an_empty_state(home.path());
    let before = toy(&repo, home.path(), &["status"]);
    assert!(before.status.success(), "{}", said(&before));
    assert!(
        said(&before).starts_with("the repo has no .mcp.json, so sessions you start here may not get wf's tools: run `toy mcp --install`\n"),
        "{}",
        said(&before)
    );
    let installed = toy(&repo, home.path(), &["mcp", "--install"]);
    assert!(installed.status.success(), "{}", said(&installed));
    assert!(
        said(&installed).starts_with("added the wf server"),
        "{}",
        said(&installed)
    );
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(repo.join(".mcp.json")).unwrap()).unwrap();
    let entry = file["mcpServers"]["wf"].to_string();
    assert!(entry.contains("$top/examples/toy/mcp.sh"), "{entry}");
    let after = toy(&repo, home.path(), &["status"]);
    assert!(!said(&after).contains(".mcp.json"), "{}", said(&after));
    let starts_only_from_the_top =
        json!({"mcpServers": {"wf": {"command": "sh", "args": ["examples/toy/mcp.sh"]}}});
    std::fs::write(repo.join(".mcp.json"), starts_only_from_the_top.to_string()).unwrap();
    let old = toy(&repo, home.path(), &["status"]);
    assert!(
        said(&old).contains("run `toy mcp --install`"),
        "{}",
        said(&old)
    );
    let replaced = toy(&repo, home.path(), &["mcp", "--install"]);
    assert!(
        said(&replaced).starts_with("updated the wf server"),
        "{}",
        said(&replaced)
    );
    let unchanged = toy(&repo, home.path(), &["mcp", "--install"]);
    assert!(
        said(&unchanged).contains("nothing changed"),
        "{}",
        said(&unchanged)
    );
}

#[test]
fn the_installed_launchers_use_the_test_build_even_when_the_test_runs_in_a_lane() {
    let world = tempfile::tempdir().unwrap();
    let ran = command_in_world(os::executable().unwrap(), world.path())
        .args([
            "--exact",
            "mcp_install_writes_launchers_that_start_with_the_cp_of_a_mac",
        ])
        .env("WF_SUBMIT", "/bin/false submit")
        .output()
        .unwrap();
    let text = said(&ran);
    assert!(
        ran.status.success(),
        "Start the installed launchers with command_in_world so hook.sh ignores the lane's WF_SUBMIT: {text}"
    );
    assert!(
        text.contains("1 passed"),
        "Update the --exact filter to match the launcher test: {text}"
    );
}

#[test]
fn mcp_install_writes_launchers_that_start_with_the_cp_of_a_mac() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    checkout(&repo);
    let bin = home.path().join("bin");
    write_cp_of_a_mac(&bin).unwrap();
    os::write_program(
        repo.join("target/release/toy"),
        "#!/bin/sh\necho \"the build got $*\"\n",
    )
    .unwrap();
    let path = format!("{}:{PATH}", bin.display());
    let installed = toy_on(&path, &repo, home.path(), &["mcp", "--install"]);
    assert!(installed.status.success(), "{}", said(&installed));
    for (launcher, starts) in [
        ("mcp.sh", "the build got mcp"),
        ("hook.sh", "the build got hook"),
    ] {
        let launched = command_in_world(repo.join("examples/toy").join(launcher), home.path())
            .current_dir(&repo)
            .env("HOME", home.path())
            .env("PATH", PATH)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            launched.status.success() && said(&launched).starts_with(starts),
            "{launcher}: {}",
            said(&launched)
        );
    }
}

#[test]
fn codex_gets_its_entry_when_named_and_status_says_when_it_differs_but_never_a_persons_own() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    checkout(&repo);
    make_an_empty_state(home.path());
    let config = repo.join(".codex/config.toml");
    let plain = toy(&repo, home.path(), &["mcp", "--install"]);
    assert!(
        plain.status.success() && !said(&plain).contains(".codex/config.toml"),
        "{}",
        said(&plain)
    );
    assert!(!config.exists());
    let named = toy(&repo, home.path(), &["mcp", "--install", "--app", "codex"]);
    assert!(
        said(&named).contains("What Codex asks you before the harness works"),
        "{}",
        said(&named)
    );
    let status = || said(&toy(&repo, home.path(), &["status"]));
    assert!(!status().contains(".codex"), "{}", status());
    let written = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        written.replace("tool_timeout_sec", "startup_timeout_sec"),
    )
    .unwrap();
    assert!(
        status().starts_with("the repo's .codex/config.toml has a wf server other than the one install writes, so sessions you start here in Codex may not get wf's tools: run `toy mcp --install`\n"),
        "{}",
        status()
    );

    checkout(home.path());
    let own = home.path().join(".codex/config.toml");
    let not_made = toy(
        home.path(),
        home.path(),
        &["mcp", "--install", "--app", "codex"],
    );
    assert!(
        !not_made.status.success() && said(&not_made).contains("your own Codex settings"),
        "{}",
        said(&not_made)
    );
    assert!(!own.parent().unwrap().exists());
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, "model = \"mine\"\n").unwrap();
    let beside = toy(home.path(), home.path(), &["mcp", "--install"]);
    assert!(beside.status.success(), "{}", said(&beside));
    assert!(!own.with_file_name("hooks.json").exists());
    let refused = toy(
        home.path(),
        home.path(),
        &["mcp", "--install", "--app", "codex"],
    );
    assert!(!refused.status.success());
    assert!(
        said(&refused).contains("your own Codex settings"),
        "{}",
        said(&refused)
    );
    assert_eq!(std::fs::read_to_string(&own).unwrap(), "model = \"mine\"\n");
}

#[test]
fn cursor_opencode_and_gemini_get_their_entries_when_named_but_a_persons_own_settings_never() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    checkout(&repo);
    make_an_empty_state(home.path());
    checkout(home.path());
    for (app, file) in [
        ("cursor", ".cursor/mcp.json"),
        ("opencode", "opencode.json"),
        ("gemini", ".gemini/settings.json"),
    ] {
        assert!(!repo.join(file).exists());
        let install = ["mcp", "--install", "--app", app];
        let named = toy(&repo, home.path(), &install);
        assert!(
            said(&named).contains("Nobody has run this entry in a real "),
            "{}",
            said(&named)
        );
        assert!(repo.join(file).exists());
        if app != "opencode" {
            let own = toy(home.path(), home.path(), &install);
            assert!(
                !own.status.success() && said(&own).contains("is your own "),
                "{}",
                said(&own)
            );
            assert!(!home.path().join(file).exists());
        }
    }
}

#[test]
fn status_outside_the_factorys_repo_says_nothing_of_mcp_json() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("world");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    make_an_empty_state(home.path());
    let shown = toy(&repo, home.path(), &["status"]);
    assert!(shown.status.success(), "{}", said(&shown));
    assert!(!said(&shown).contains(".mcp.json"), "{}", said(&shown));
    let refused = toy(&repo, home.path(), &["mcp", "--install"]);
    assert!(!refused.status.success());
    assert!(
        said(&refused).contains("has no examples/toy/Cargo.toml"),
        "{}",
        said(&refused)
    );
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "starts the factory through GNU timeout"
)]
fn a_lane_in_the_factorys_repo_says_once_at_its_start_that_mcp_json_lacks_wf() {
    let home = tempfile::tempdir().unwrap();
    let seeded = toy::seed(&home.path().join("world"), &[]).unwrap();
    std::fs::create_dir_all(seeded.repo.join("examples/toy")).unwrap();
    std::fs::write(seeded.repo.join("examples/toy/Cargo.toml"), "").unwrap();
    let lane = command_in_world("timeout", home.path())
        .args(["--kill-after=10", "120", env!("CARGO_BIN_EXE_toy")])
        .args(["lane", "--name", "t", "--until-empty"])
        .current_dir(&seeded.repo)
        .env_remove("WF_STATE_DIR")
        .env("WF_USAGE_FILE", home.path().join("usage.json"))
        .env("WF_GITHUB_FILE", home.path().join("github.json"))
        .env("TOY_WORKER", "/bin/false")
        .output()
        .unwrap();
    assert!(lane.status.success(), "{}", said(&lane));
    let told = said(&lane);
    assert_eq!(
        told.matches("the repo has no .mcp.json, so sessions you start here may not get wf's tools: run `toy mcp --install`").count(),
        1,
        "{told}"
    );
}
