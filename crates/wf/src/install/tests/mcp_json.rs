use std::path::Path;

use serde_json::{Value, json};

use super::super::json_in_place;
use super::super::mcp_entry::pinned_entry;
use super::super::{App, BeforeInstall, Found, Install, MCP_JSON, Written, take_out_of_a_checkout};
use super::{gbaa, repo_with_manifest};

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    fn holding(text: &str) -> Repo {
        let dir = tempfile::tempdir().unwrap();
        repo_with_manifest(dir.path());
        std::fs::write(dir.path().join(MCP_JSON), text).unwrap();
        Repo { dir }
    }

    fn top(&self) -> &Path {
        self.dir.path()
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.top().join(MCP_JSON)).unwrap()
    }

    fn installs(&self) -> Written {
        gbaa().write_mcp_json(self.top()).unwrap().done
    }

    fn refuses(&self) -> String {
        let before = self.text();
        let refused = gbaa().write_mcp_json(self.top()).unwrap_err().to_string();
        assert_eq!(self.text(), before);
        assert!(!self.top().join("harness/mcp.sh").exists());
        refused
    }

    fn drift(&self) -> Option<Found> {
        gbaa().mcp_json_drift(self.top()).map(|drift| drift.found)
    }
}

const TWO_SERVERS: &str = "{\n\t\"mcpServers\": {\n\t\t\"zed\": {\n\t\t\t\"command\": \"npx\",\n\t\t\t\"args\": [\"-y\", \"zed\"]\n\t\t},\n\t\t\"docs\": {\n\t\t\t\"type\": \"http\",\n\t\t\t\"url\": \"https://example.com/mcp\"\n\t\t}\n\t}\n}";

#[test]
fn an_install_adds_its_lines_to_a_file_with_servers_and_changes_no_other_byte() {
    for before in [
        String::from(TWO_SERVERS),
        TWO_SERVERS.replace('\n', "\r\n"),
        TWO_SERVERS.replace('\t', "    ") + "\n",
    ] {
        let repo = Repo::holding(&before);
        assert_eq!(repo.installs(), Written::Added);
        let after = repo.text();
        let kept = before.find("example.com/mcp\"").unwrap();
        let kept = kept + before[kept..].find('}').unwrap() + 1;
        let (head, tail) = before.split_at(kept);
        let added = after
            .strip_prefix(head)
            .and_then(|rest| rest.strip_suffix(tail))
            .unwrap_or_else(|| panic!("{after}"));
        assert!(added.trim_start_matches(',').trim().starts_with("\"wf\""));
        let of_windows = added.matches("\r\n").count();
        let lines = added.matches('\n').count();
        assert_eq!(of_windows, if before.contains('\r') { lines } else { 0 });
        assert_eq!(repo.drift(), None);
        assert_eq!(repo.installs(), Written::Unchanged);
        assert_eq!(repo.text(), after);
        assert_eq!(
            json_in_place::Form::Json
                .without(&after, &["mcpServers", "wf"])
                .unwrap(),
            before
        );
    }
}

#[test]
fn a_server_named_wf_that_runs_another_program_is_left_and_named() {
    let another_crate = json!({
        "command": "cargo",
        "args": ["run", "-q", "--release", "--manifest-path", "tools/Cargo.toml", "--bin", "tools", "--", "mcp"],
    });
    for (theirs, named) in [
        (
            json!({"command": "workflows", "args": ["--token", "a-secret"]}),
            "runs \"workflows\"",
        ),
        (
            json!({"command": "sh", "args": ["tools/mcp.sh"]}),
            "runs \"sh\"",
        ),
        (
            json!({"command": "sh", "args": ["-c", "exec sh \"$top/harness/mcp.sh\""]}),
            "runs \"sh\"",
        ),
        (another_crate, "runs \"cargo\""),
        (
            json!({"type": "http", "url": "https://example.com"}),
            "starts no command",
        ),
        (Value::Null, "starts no command"),
    ] {
        let repo = Repo::holding(&json!({"mcpServers": {"wf": theirs}}).to_string());
        let refused = repo.refuses();
        for part in [
            "a server named \"wf\"",
            named,
            "rename or remove that server, then run `gbaa mcp --install` again",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        assert!(!refused.contains("a-secret"), "{refused}");
        assert_eq!(repo.drift(), Some(Found::NotOurs));
        let line = gbaa().mcp_json_drift(repo.top()).unwrap().line();
        assert!(line.contains("rename or remove that server"), "{line}");
    }
}

#[test]
fn every_entry_an_earlier_wf_wrote_is_updated_where_it_stands() {
    let through_cargo = |manifest: &str, bin: &str| {
        json!({
            "command": "cargo",
            "args": ["run", "-q", "--release", "--manifest-path", manifest, "--bin", bin, "--", "mcp"],
        })
    };
    let before_a_move = super::Install::new("old", "old/Cargo.toml", "old").unwrap();
    for older in [
        through_cargo("harness/Cargo.toml", "gbaa-factory"),
        through_cargo("harness/Cargo.toml", "before-a-rename"),
        through_cargo("before/a/move/Cargo.toml", "gbaa-factory"),
        json!({"command": "sh", "args": ["harness/mcp.sh"]}),
        json!({"command": "sh", "args": ["old/mcp.sh"]}),
        before_a_move.mcp_entry(),
        json!({"command": "wf", "args": ["mcp"]}),
        json!({"command": "sh", "args": ["wf.sh", "mcp"]}),
        pinned_entry(),
    ] {
        let file = |entry: &Value| {
            let entry = serde_json::to_string_pretty(entry)
                .unwrap()
                .replace('\n', "\n    ");
            format!(
                "{{\n  \"mcpServers\": {{\n    \"wf\": {entry},\n    \"zed\": {{\"args\": [1, 2]}}\n  }}\n}}\n"
            )
        };
        let repo = Repo::holding(&file(&older));
        std::fs::create_dir_all(repo.top().join("old")).unwrap();
        std::fs::write(repo.top().join("old/mcp.sh"), before_a_move.launcher()).unwrap();
        assert_eq!(repo.drift(), Some(Found::Differs), "{older}");
        assert_eq!(repo.installs(), Written::Updated, "{older}");
        assert_eq!(repo.text(), file(&gbaa().mcp_entry()));
        assert_eq!(repo.drift(), None);
    }
}

#[test]
fn removing_either_pinned_start_keeps_the_other_servers() {
    for entry in [
        json!({"command": "sh", "args": ["wf.sh", "mcp"]}),
        pinned_entry(),
    ] {
        let before = json!({"mcpServers": {"wf": entry, "other": {"command": "another"}}});
        let repo = Repo::holding(&before.to_string());
        let nothing_kept = BeforeInstall::kept_in(&repo.top().join("no-state"));
        let taken_out = take_out_of_a_checkout(repo.top(), None, &nothing_kept).unwrap();
        for change in &taken_out.changes {
            change.make(repo.top()).unwrap();
        }
        assert_eq!(
            serde_json::from_str::<Value>(&repo.text()).unwrap(),
            json!({"mcpServers": {"other": {"command": "another"}}})
        );
    }
}

#[test]
fn a_file_with_a_key_twice_is_refused_naming_the_key() {
    for (text, key) in [
        (r#"{"mcpServers": {}, "mcpServers": {}}"#, "\"mcpServers\""),
        (r#"{"mcpServers": {"wf": {}, "wf": {}}}"#, "\"wf\""),
    ] {
        let repo = Repo::holding(text);
        let refused = repo.refuses();
        assert!(
            refused.contains(&format!("holds the key {key} twice")),
            "{refused}"
        );
        assert!(refused.contains("keep one of them"), "{refused}");
        assert_eq!(repo.drift(), Some(Found::Twice));
    }
}

#[test]
fn an_empty_file_gets_what_a_missing_one_gets() {
    let repo = Repo::holding("");
    assert_eq!(repo.drift(), Some(Found::NoEntry));
    assert_eq!(repo.installs(), Written::Added);
    let filled = repo.text();
    std::fs::remove_file(repo.top().join(MCP_JSON)).unwrap();
    assert_eq!(repo.installs(), Written::Added);
    assert_eq!(repo.text(), filled);
}

#[test]
fn wf_without_the_factory_knows_from_the_entry_what_was_installed_and_takes_it_all_out() {
    let repo = tempfile::tempdir().unwrap();
    let top = repo.path().canonicalize().unwrap();
    repo_with_manifest(&top);
    let every_app = [App::Codex, App::Cursor, App::OpenCode, App::Gemini];
    gbaa().write_entries(&top, &every_app).unwrap();
    let found = Install::that_wrote_the_entry_in(&top).unwrap();
    assert_eq!(
        (&found.name, &found.manifest),
        (&gbaa().name, &gbaa().manifest)
    );
    let nothing_kept = BeforeInstall::kept_in(&top.join("no-state"));
    let taken_out = take_out_of_a_checkout(&top, Some(&found), &nothing_kept).unwrap();
    assert!(taken_out.stays.is_empty() && taken_out.refused.is_empty());
    for change in &taken_out.changes {
        change.make(&top).unwrap();
    }
    let mut left: Vec<_> = std::fs::read_dir(&top)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, [".git", "harness"]);
    assert_eq!(std::fs::read_dir(top.join("harness")).unwrap().count(), 1);
    assert!(Install::that_wrote_the_entry_in(&top).is_none());
}
