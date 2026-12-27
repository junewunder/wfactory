use std::path::{Path, PathBuf};

use serde_json::Value;

use super::super::codex_entry::CODEX_CONFIG;
use super::super::{App, Found, MCP_JSON, Written};
use super::{gbaa, repo_with_manifest};

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        repo_with_manifest(dir.path());
        Repo { dir }
    }

    fn holding(text: &str) -> Repo {
        let repo = Repo::new();
        std::fs::create_dir_all(repo.top().join(".codex")).unwrap();
        std::fs::write(repo.config(), text).unwrap();
        repo
    }

    fn top(&self) -> &Path {
        self.dir.path()
    }

    fn config(&self) -> PathBuf {
        self.top().join(CODEX_CONFIG)
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.config()).unwrap()
    }

    fn installs(&self) -> Option<Written> {
        let installed = gbaa().write_mcp_json(self.top()).unwrap();
        installed.codex.map(|codex| codex.done)
    }

    fn refuses(&self) -> String {
        let before = self.text();
        let refused = gbaa().write_mcp_json(self.top()).unwrap_err().to_string();
        assert_eq!(self.text(), before);
        assert!(!self.top().join(MCP_JSON).exists());
        refused
    }

    fn drift(&self) -> Option<Found> {
        gbaa().codex_drift(self.top()).map(|drift| drift.found)
    }

    fn entry(&self) -> Value {
        toml::from_str::<Value>(&self.text()).unwrap()["mcp_servers"]["wf"].clone()
    }
}

const THEIRS: &str = "# mine\nmodel   = 'x' # why\n\n[mcp_servers.zed]\ncommand = \"npx\"\nargs = [ \"-y\",\n  \"zed\" ]\n\n[a]\nb.c = 1";

#[test]
fn the_first_submodule_calls_for_new_start_lines_in_both_apps() {
    let repo = Repo::holding("");
    repo.installs();
    let now = gbaa().mcp_entry()["args"][1].as_str().unwrap().to_owned();
    let earlier = r#"top=$(git rev-parse --show-toplevel 2>/dev/null) || { echo "gbaa: its harness did not start: git finds no checkout around this folder" >&2; exit 1; }; exec sh "$top/harness/mcp.sh""#;
    let file = repo.top().join(MCP_JSON);
    let json = std::fs::read_to_string(&file).unwrap();
    let quoted = |s: &str| serde_json::to_string(s).unwrap();
    std::fs::write(&file, json.replace(&quoted(&now), &quoted(earlier))).unwrap();
    std::fs::write(repo.config(), repo.text().replace(&now, earlier)).unwrap();
    assert_eq!(repo.installs(), Some(Written::Unchanged));
    std::fs::write(
        repo.top().join(".gitmodules"),
        "[submodule \"a\"]\npath = a\n",
    )
    .unwrap();
    assert_eq!(repo.drift(), Some(Found::Differs));
    assert_eq!(
        gbaa().mcp_json_drift(repo.top()).unwrap().found,
        Found::Differs
    );
    assert_eq!(repo.installs(), Some(Written::Updated));
    assert_eq!(repo.entry()["args"][1], now);
    assert_eq!(std::fs::read_to_string(file).unwrap(), json);
}

#[test]
fn an_install_adds_its_table_after_every_byte_of_the_file_and_a_second_changes_nothing() {
    for before in [
        String::new(),
        String::from(THEIRS),
        format!("{THEIRS}\n"),
        THEIRS.replace('\n', "\r\n"),
        String::from("mcp_servers.zed.command = 'z'\n"),
        String::from("[mcp_servers]\nzed = { command = 'z' }\n"),
    ] {
        let repo = Repo::holding(&before);
        assert_eq!(repo.drift(), Some(Found::NoEntry));
        assert_eq!(repo.installs(), Some(Written::Added), "{before}");
        let after = repo.text();
        let added = after.strip_prefix(&before).unwrap();
        assert!(
            added.trim_start().starts_with("[mcp_servers.wf]"),
            "{added}"
        );
        if before.contains('\r') {
            assert_eq!(added.matches('\n').count(), added.matches("\r\n").count());
        }
        assert_eq!(repo.drift(), None);
        assert_eq!(repo.installs(), Some(Written::Unchanged));
        assert_eq!(repo.text(), after);
    }
}

#[test]
fn servers_on_one_line_get_one_more_there() {
    for (before, head, tail) in [
        (
            "mcp_servers = { zed = { command = 'z' } } # all\nx = 1\n",
            "mcp_servers = { zed = { command = 'z' }, wf = {",
            "} } # all\nx = 1\n",
        ),
        ("mcp_servers = {}\n", "mcp_servers = { wf = {", "} }\n"),
    ] {
        let repo = Repo::holding(before);
        assert_eq!(repo.installs(), Some(Written::Added));
        let after = repo.text();
        assert!(after.starts_with(head) && after.ends_with(tail), "{after}");
        assert_eq!(repo.drift(), None);
    }
}

#[test]
fn an_entry_that_differs_is_drift_and_only_what_differs_is_written() {
    let repo = Repo::holding("");
    repo.installs();
    let ours = repo.text();
    let start = ours.find("env_vars").unwrap();
    let end = ours.find("tool_timeout_sec").unwrap();
    let limit = ours[end..].trim_end().to_owned();
    let without_variables = format!("{}{}", &ours[..start], &ours[end..]);
    for (before, kept) in [
        (
            ours.replace(&limit, "tool_timeout_sec = 60 # short"),
            "# short",
        ),
        (without_variables.clone(), "[mcp_servers.wf]\n"),
        (
            without_variables.replace(&limit, "env_vars = ['THEIRS'] # own\nenabled = false\n[z]"),
            "] # own\nenabled = false\n[z]",
        ),
    ] {
        let repo = Repo::holding(&before);
        assert_eq!(repo.drift(), Some(Found::Differs), "{before}");
        assert_eq!(repo.installs(), Some(Written::Updated));
        let after = repo.text();
        assert!(after.contains(kept), "{after}");
        assert_eq!(repo.drift(), None);
        assert_eq!(repo.installs(), Some(Written::Unchanged));
        assert_eq!(repo.text(), after);
        let variables = repo.entry()["env_vars"].clone();
        let names_theirs = variables
            .as_array()
            .unwrap()
            .iter()
            .any(|it| it == "THEIRS");
        assert_eq!(names_theirs, before.contains("THEIRS"));
    }
}

#[test]
fn an_older_entry_is_updated_in_the_form_it_was_written_in() {
    for (before, starts) in [
        (
            "[mcp_servers]\nwf.command = 'sh'\nwf.args = ['harness/mcp.sh']\n",
            "[mcp_servers]\nwf.env_vars = [",
        ),
        (
            "mcp_servers.wf = { command = 'sh', args = ['harness/mcp.sh'] }\n",
            "mcp_servers.wf = { env_vars = [",
        ),
    ] {
        let repo = Repo::holding(before);
        assert_eq!(repo.drift(), Some(Found::Differs));
        assert_eq!(repo.installs(), Some(Written::Updated));
        assert!(repo.text().starts_with(starts), "{}", repo.text());
        assert_eq!(repo.drift(), None);
    }
}

#[test]
fn what_an_install_cannot_change_alone_is_refused_and_every_file_left() {
    for (text, found, says) in [
        ("model = ", Found::NotToml, "is not TOML"),
        ("mcp_servers = 3\n", Found::NoEntry, "[mcp_servers.wf]"),
        (
            "[mcp_servers.wf]\ncommand = 'workflows'\nargs = ['a-secret']\n",
            Found::NotOurs,
            "rename or remove that server",
        ),
    ] {
        let repo = Repo::holding(text);
        assert_eq!(repo.drift(), Some(found), "{text}");
        let refused = repo.refuses();
        assert!(refused.contains(says), "{refused}");
        assert!(!refused.contains("a-secret"), "{refused}");
    }
}

#[test]
fn codex_is_written_for_where_its_folder_is_or_it_is_named() {
    let repo = Repo::new();
    for _ in 0..2 {
        assert_eq!(repo.installs(), None);
        assert_eq!(repo.drift(), None);
        assert!(!repo.config().exists());
    }
    let named = gbaa().write_entries(repo.top(), &[App::Codex]).unwrap();
    assert_eq!(named.codex.unwrap().done, Written::Added);
    std::fs::remove_file(repo.config()).unwrap();
    assert_eq!(repo.drift(), None, "only wf's own hooks are left there");
    std::fs::write(repo.top().join(".codex/theirs.md"), "").unwrap();
    assert_eq!(repo.drift(), Some(Found::NoFile));
    assert_eq!(repo.installs(), Some(Written::Added));
}

#[test]
fn a_persons_own_settings_are_left_when_the_checkout_reaches_them_by_a_link() {
    let own = tempfile::tempdir().unwrap();
    let file = own.path().join("config.toml");
    std::fs::write(&file, "model = 'mine'\n").unwrap();
    let mut install = gbaa();
    install.codex_homes = vec![own.path().to_owned()];
    let by_folder = Repo::new();
    std::os::unix::fs::symlink(own.path(), by_folder.top().join(".codex")).unwrap();
    let by_file = Repo::new();
    std::fs::create_dir(by_file.top().join(".codex")).unwrap();
    std::os::unix::fs::symlink(&file, by_file.config()).unwrap();
    for repo in [by_folder, by_file] {
        assert_eq!(install.codex_drift(repo.top()), None);
        let installed = install.write_mcp_json(repo.top()).unwrap();
        assert!(installed.codex.is_none());
        assert!(install.write_entries(repo.top(), &[App::Codex]).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "model = 'mine'\n");
        assert!(!own.path().join("hooks.json").exists());
    }
}

#[test]
fn a_persons_own_settings_are_left_when_they_are_a_link_into_the_checkout() {
    let own = tempfile::tempdir().unwrap();
    let mut install = gbaa();
    install.codex_homes = vec![own.path().to_owned()];
    let repo = Repo::holding("model = 'mine'\n");
    std::os::unix::fs::symlink(repo.config(), own.path().join("config.toml")).unwrap();
    assert_eq!(install.codex_drift(repo.top()), None);
    let installed = install.write_mcp_json(repo.top()).unwrap();
    assert!(installed.codex.is_none());
    assert!(install.write_entries(repo.top(), &[App::Codex]).is_err());
    assert_eq!(repo.text(), "model = 'mine'\n");

    std::fs::remove_file(repo.config()).unwrap();
    assert_eq!(install.codex_drift(repo.top()), None);
    assert!(install.write_entries(repo.top(), &[App::Codex]).is_err());
    assert!(!repo.config().exists());
}

#[test]
fn a_persons_own_settings_are_not_made_where_their_folder_is_not_there_yet() {
    let repo = Repo::new();
    let mut install = gbaa();
    install.codex_homes = vec![repo.top().join(".codex")];
    let refused = install
        .write_entries(repo.top(), &[App::Codex])
        .unwrap_err()
        .to_string();
    assert!(refused.contains("your own Codex settings"), "{refused}");
    assert!(!repo.top().join(".codex").exists());

    install.codex_homes = vec![repo.top().join("not-made/.codex")];
    let beside = install.write_entries(repo.top(), &[App::Codex]).unwrap();
    assert_eq!(beside.codex.unwrap().done, Written::Added);
}

#[test]
fn the_variables_that_jobs_name_reach_a_server_codex_or_gemini_starts_and_adding_one_is_drift() {
    let repo = Repo::holding("");
    repo.installs();
    let named_by_jobs = [
        "DEPLOY_TOKEN",
        "DATABASE_URL",
        "deploy_token",
        "HOME",
        "GH_TOKEN",
    ];
    let mut install = gbaa();
    install.job_variables = named_by_jobs.map(String::from).to_vec();
    let drift = install.codex_drift(repo.top()).map(|drift| drift.found);
    assert_eq!(drift, Some(Found::Differs));
    install.write_entries(repo.top(), &[App::Gemini]).unwrap();
    let entry = repo.entry();
    let named = entry["env_vars"].as_array().unwrap();
    let times = |name: &str| named.iter().filter(|it| *it == name).count();
    assert_eq!(named_by_jobs.map(times), [1, 1, 1, 0, 1]);
    assert_eq!(install.codex_drift(repo.top()), None);
    let gemini = std::fs::read_to_string(repo.top().join(".gemini/settings.json")).unwrap();
    let gemini: Value = serde_json::from_str(&gemini).unwrap();
    let env = &gemini["mcpServers"]["wf"]["env"];
    for name in named_by_jobs {
        assert_eq!(env[name], format!("${name}"), "{env}");
    }
}

#[test]
fn every_variable_wf_hands_to_a_job_reaches_a_server_codex_starts() {
    let repo = Repo::holding("");
    repo.installs();
    let named = repo.entry()["env_vars"].clone();
    let named = named.as_array().unwrap();
    let always = ["HOME", "PATH", "SHELL", "USER", "LANG", "LOGNAME"];
    for name in crate::job::PASSED_THROUGH {
        assert!(
            always.contains(name) || named.iter().any(|it| it == name),
            "Codex starts wf's server without {name}: name it in passed_on"
        );
    }
}
