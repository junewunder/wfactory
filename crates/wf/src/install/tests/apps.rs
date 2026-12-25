use std::path::Path;

use serde_json::{Value, json};

use super::super::{App, AppInstalled, MCP_JSON, Written};
use super::{gbaa, repo_with_manifest};
use crate::output::Render;

const EVERY_APP: [App; 3] = [App::Cursor, App::OpenCode, App::Gemini];
const EVERY_FILE: [&str; 3] = [".cursor/mcp.json", "opencode.json", ".gemini/settings.json"];

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    dir
}

fn put(top: &Path, file: &str, text: &str) {
    let path = top.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn text(top: &Path, file: &str) -> String {
    std::fs::read_to_string(top.join(file)).unwrap()
}

fn installed(top: &Path, named: &[App]) -> Vec<AppInstalled> {
    gbaa().write_entries(top, named).unwrap().apps
}

fn done(top: &Path) -> Vec<Written> {
    installed(top, &[]).iter().map(|app| app.done).collect()
}

#[test]
fn each_app_named_gets_an_entry_in_the_form_its_documentation_shows() {
    let repo = repo();
    installed(repo.path(), &EVERY_APP);
    let [cursor, opencode, gemini] =
        EVERY_FILE.map(|file| serde_json::from_str::<Value>(&text(repo.path(), file)).unwrap());
    assert_eq!(
        cursor,
        json!({"mcpServers": {"wf": {
            "type": "stdio",
            "command": "sh",
            "args": ["${workspaceFolder}/harness/mcp.sh"],
        }}})
    );
    let start = gbaa().mcp_entry()["args"][1].clone();
    assert_eq!(
        opencode,
        json!({"mcp": {"wf": {
            "type": "local",
            "command": ["sh", "-c", start],
            "timeout": 1_260_000,
        }}})
    );
    assert_eq!(
        gemini,
        json!({"mcpServers": {"wf": {
            "command": "sh",
            "args": ["harness/mcp.sh"],
            "env": {
                "GH_TOKEN": "$GH_TOKEN",
                "GITHUB_TOKEN": "$GITHUB_TOKEN",
                "GH_ENTERPRISE_TOKEN": "$GH_ENTERPRISE_TOKEN",
                "GITHUB_ENTERPRISE_TOKEN": "$GITHUB_ENTERPRISE_TOKEN",
                "SSH_AUTH_SOCK": "$SSH_AUTH_SOCK",
            },
            "timeout": 1_260_000,
        }}})
    );
}

#[test]
fn a_repo_without_a_file_of_an_app_gets_none_and_one_with_a_sign_of_it_gets_that_apps_alone() {
    let plain = repo();
    assert!(installed(plain.path(), &[]).is_empty());
    for file in EVERY_FILE {
        assert!(!plain.path().join(file).exists(), "{file}");
    }
    for (sign, expected) in [
        (".cursor/rules/a.mdc", ".cursor/mcp.json"),
        (".cursorrules", ".cursor/mcp.json"),
        (".opencode/agents/a.md", "opencode.json"),
        ("opencode.jsonc", "opencode.jsonc"),
        ("GEMINI.md", ".gemini/settings.json"),
        (".gemini/commands/a.toml", ".gemini/settings.json"),
    ] {
        let repo = repo();
        put(repo.path(), sign, "");
        let written = installed(repo.path(), &[]);
        assert_eq!(written.len(), 1, "{sign}");
        assert_eq!(written[0].path, repo.path().join(expected));
    }
}

#[test]
fn everything_else_in_each_file_stays_and_a_second_install_changes_nothing() {
    for (file, before) in [
        (
            ".cursor/mcp.json",
            "{\n\t// ours\n\t\"mcpServers\": {\n\t\t\"zed\": { \"command\":\"z\" }, // why\n\t},\n}",
        ),
        (
            "opencode.jsonc",
            "{\n  \"$schema\": \"https://opencode.ai/config.json\",\n  /* models */\n  \"model\": \"a/b\", // cheap\n}\n",
        ),
        (
            "opencode.json",
            "{\"mcp\":{\"servers\":{\"zed\":{\"type\":\"local\",\"command\":[\"z\"]}}}}",
        ),
        (
            "opencode.json",
            "{\n  \"mcp\": {\n    \"zed\": { \"type\": \"local\", \"command\": [\"z\"] }\n  }\n}\n",
        ),
        (
            ".gemini/settings.json",
            "{\r\n    // ours\r\n    \"mcpServers\": {\r\n        // none yet\r\n    }\r\n}\r\n",
        ),
    ] {
        let repo = repo();
        put(repo.path(), file, before);
        assert_eq!(done(repo.path()), [Written::Added], "{file}");
        let after = text(repo.path(), file);
        let mut rest = after.chars();
        for wanted in before.chars() {
            assert!(rest.any(|found| found == wanted), "{after}");
        }
        for comment in before.lines().filter(|line| line.contains("//")) {
            assert!(after.contains(comment), "{after}");
        }
        assert_eq!(done(repo.path()), [Written::Unchanged]);
        assert_eq!(text(repo.path(), file), after);
    }
}

#[test]
fn an_opencode_file_gets_the_entry_where_the_versions_that_read_the_file_look_for_it() {
    let direct = json!({"type": "local", "command": ["z"]});
    for (mcp, at, limit_at) in [
        (json!({"zed": direct}), "/mcp/wf", "/timeout"),
        (json!({"zed": {"enabled": false}}), "/mcp/wf", "/timeout"),
        (json!({"servers": direct}), "/mcp/wf", "/timeout"),
        (json!({"timeout": {"startup": 9}}), "/mcp/wf", "/timeout"),
        (json!({}), "/mcp/wf", "/timeout"),
        (
            json!({"servers": {"zed": direct}}),
            "/mcp/servers/wf",
            "/timeout/execution",
        ),
        (
            json!({"servers": {"type": direct}}),
            "/mcp/servers/wf",
            "/timeout/execution",
        ),
    ] {
        let repo = repo();
        let before = json!({ "mcp": mcp });
        put(repo.path(), "opencode.json", &before.to_string());
        assert_eq!(done(repo.path()), [Written::Added], "{before}");
        let mut after: Value = serde_json::from_str(&text(repo.path(), "opencode.json")).unwrap();
        let entry = after.pointer(at).unwrap();
        assert_eq!(entry.pointer(limit_at), Some(&json!(1_260_000)), "{after}");
        let (parent, _) = at.rsplit_once('/').unwrap();
        let siblings = after.pointer_mut(parent).unwrap().as_object_mut().unwrap();
        siblings.remove("wf");
        assert_eq!(after, before);
    }
}

#[test]
fn an_opencode_entry_is_updated_wherever_it_stands_and_not_added_a_second_time() {
    let start = gbaa().mcp_entry()["args"][1].clone();
    let old = json!({"type": "local", "command": ["sh", "-c", start], "timeout": 5});
    for mcp in [
        json!({"wf": old, "servers": {"zed": {"type": "local", "command": ["z"]}}}),
        json!({"servers": {"wf": old}}),
        json!({"wf": old, "servers": {"wf": old}}),
    ] {
        let repo = repo();
        put(
            repo.path(),
            "opencode.json",
            &json!({ "mcp": mcp }).to_string(),
        );
        assert_eq!(done(repo.path()), [Written::Updated], "{mcp}");
        let after = text(repo.path(), "opencode.json");
        assert!(!after.contains("\"timeout\":5"), "{after}");
        assert_eq!(
            after.matches("\"wf\"").count(),
            mcp.to_string().matches("\"wf\"").count(),
            "{after}"
        );
        assert_eq!(done(repo.path()), [Written::Unchanged]);
    }
}

#[test]
fn an_old_entry_is_brought_up_to_date_and_keeps_what_a_person_added() {
    let repo = repo();
    installed(repo.path(), &EVERY_APP);
    let ours = EVERY_FILE.map(|file| text(repo.path(), file));
    for (file, now, old) in [
        (
            EVERY_FILE[0],
            "\"stdio\"",
            "\"stdio\", // mine\n \"envFile\": \".env\"",
        ),
        (
            EVERY_FILE[1],
            "\"timeout\": 1260000",
            "\"enabled\": false, \"timeout\": 5",
        ),
        (
            EVERY_FILE[2],
            "\"$GH_TOKEN\"",
            "\"\", \"MY_KEY\": \"$MY_KEY\"",
        ),
    ] {
        put(
            repo.path(),
            file,
            &text(repo.path(), file).replace(now, old),
        );
    }
    assert_eq!(
        done(repo.path()),
        [Written::Unchanged, Written::Updated, Written::Updated]
    );
    let [cursor, opencode, gemini] = EVERY_FILE.map(|file| text(repo.path(), file));
    assert!(cursor.contains("// mine\n \"envFile\""), "{cursor}");
    assert_eq!(
        opencode,
        ours[1].replace("\"timeout\"", "\"enabled\": false, \"timeout\"")
    );
    assert_eq!(
        gemini,
        ours[2].replace("\"$GH_TOKEN\"", "\"$GH_TOKEN\", \"MY_KEY\": \"$MY_KEY\"")
    );
}

#[test]
fn a_file_that_cannot_be_added_to_or_holds_another_wf_is_left_and_nothing_else_is_written() {
    for (file, before, said) in [
        (EVERY_FILE[0], "{ nope", "is not JSON"),
        (EVERY_FILE[1], "[]", "make it {\"mcp\": {}}"),
        (
            EVERY_FILE[1],
            r#"{"mcp": {"servers": {"wf": {"type": "local", "command": ["npx", "wf"]}}}}"#,
            "runs \"npx\" and that mcp --install did not write",
        ),
        (
            EVERY_FILE[1],
            r#"{"mcp": {"wf": {"type": "local", "command": ["npx", "wf"]}}}"#,
            "runs \"npx\" and that mcp --install did not write",
        ),
        (
            EVERY_FILE[1],
            r#"{"mcp": {"wf": {"enabled": false}, "servers": {}}}"#,
            "starts no command and that mcp --install did not write",
        ),
        (
            EVERY_FILE[2],
            r#"{"mcpServers": {"wf": {"httpUrl": "https://example.com"}}}"#,
            "starts no command and that mcp --install did not write",
        ),
    ] {
        let repo = repo();
        put(repo.path(), file, before);
        let refused = gbaa().write_mcp_json(repo.path()).unwrap_err().to_string();
        assert!(refused.contains(said), "{refused}");
        assert_eq!(text(repo.path(), file), before);
        assert!(!repo.path().join(MCP_JSON).exists());
    }
}

#[test]
fn a_persons_own_settings_are_never_written() {
    let home = repo();
    let mut install = gbaa();
    install.own_app_folders = super::super::a_persons_own_folders(&|name| {
        (name == "HOME").then(|| home.path().to_owned())
    });
    put(home.path(), ".cursor/mcp.json", "{}");
    put(home.path(), ".gemini/settings.json", "{}");
    let written = install.write_mcp_json(home.path()).unwrap();
    assert!(written.apps.is_empty());
    for (app, file) in [
        (App::Cursor, ".cursor/mcp.json"),
        (App::Gemini, ".gemini/settings.json"),
    ] {
        let refused = install.write_entries(home.path(), &[app]).unwrap_err();
        assert!(refused.to_string().contains("is your own"), "{refused}");
        assert_eq!(text(home.path(), file), "{}");
    }

    let linked = repo();
    put(linked.path(), "opencode.json", "{}");
    let own = home.path().join(".config/opencode");
    std::fs::create_dir_all(&own).unwrap();
    std::os::unix::fs::symlink(
        linked.path().join("opencode.json"),
        own.join("opencode.json"),
    )
    .unwrap();
    assert!(
        install
            .write_mcp_json(linked.path())
            .unwrap()
            .apps
            .is_empty()
    );
    assert_eq!(text(linked.path(), "opencode.json"), "{}");
}

#[test]
fn the_output_says_for_each_app_who_has_run_it_and_for_cursor_what_is_cut() {
    let repo = repo();
    let named = [App::Codex, App::Cursor, App::OpenCode, App::Gemini];
    for _ in 0..2 {
        let said = gbaa().write_entries(repo.path(), &named).unwrap().human();
        assert!(said.contains("This entry has run in real Claude Code sessions"));
        assert!(said.contains("Nobody has run this entry in a whole Codex session yet"));
        for app in ["Cursor", "OpenCode", "Gemini CLI"] {
            let line = format!("Nobody has run this entry in a real {app} session yet");
            assert_eq!(said.matches(&line).count(), 1, "{said}");
        }
        assert!(said.contains("a call that waits longer is cut, such as run_check"));
    }
}
