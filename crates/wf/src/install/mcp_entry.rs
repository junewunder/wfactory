use std::path::Path;

use anyhow::Context;
use serde_json::{Value, json};

use super::apps::without_the_server_and_what_it_leaves_empty;
use super::json_in_place::{Form, Unfit};
use super::pinned::PINNED_LAUNCHER;
use super::{
    Found, Install, LAUNCHER, LAUNCHER_MARK, MCP_JSON, MCP_SERVER, McpJsonDrift, Planned, Written,
    plain,
};

const ENTRY: [&str; 2] = ["mcpServers", MCP_SERVER];

pub(crate) fn session_entry(top: &Path) -> anyhow::Result<Option<Value>> {
    let text = std::fs::read_to_string(top.join(MCP_JSON))?;
    Ok(Form::Json.value_at(&text, &ENTRY)?)
}

fn start_line(name: &str, launcher: &str, submodules: bool) -> String {
    let lookup = if submodules {
        let find = crate::logging::FIND_HARNESS
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            r#"{find}; has_launcher() {{ [ -f "$top/{launcher}" ]; }}; find_harness has_launcher || {{ echo "{name}: no {launcher} in $looked" >&2; exit 1; }}; "#
        )
    } else {
        String::new()
    };
    format!(
        "top=$(git rev-parse --show-toplevel 2>/dev/null) || {{ echo \"{name}: its harness did not start: git finds no checkout around this folder\" >&2; exit 1; }}; {lookup}exec sh \"$top/{launcher}\""
    )
}

fn is_a_start_line(line: &str) -> bool {
    name_and_launcher(line).is_some()
}

fn name_and_launcher(line: &str) -> Option<(&str, &str)> {
    let name = line
        .split_once("echo \"")
        .and_then(|(_, rest)| rest.split_once(": "))
        .map(|(name, _)| name);
    let launcher = line
        .rsplit_once("\"$top/")
        .and_then(|(_, rest)| rest.strip_suffix('"'));
    let (name, launcher) = name.zip(launcher)?;
    let is_one = plain(name)
        && is_a_launchers_path(launcher)
        && [true, false]
            .into_iter()
            .any(|submodules| line == start_line(name, launcher, submodules));
    is_one.then_some((name, launcher))
}

fn is_a_launchers_path(path: &str) -> bool {
    plain(path) && Path::new(path).file_name().is_some_and(|it| it == LAUNCHER)
}

pub(super) fn pinned_entry() -> Value {
    let launch = start_line(MCP_SERVER, PINNED_LAUNCHER, true);
    json!({"command": "sh", "args": ["-c", format!("{launch} mcp")]})
}

fn starts_pinned(entry: &Value) -> bool {
    entry["command"] == "sh"
        && (entry["args"] == json!([PINNED_LAUNCHER, "mcp"])
            || entry["args"] == pinned_entry()["args"])
}

pub(super) fn starts_the_pinned_server(text: &str) -> Result<Option<bool>, Unfit> {
    let held = Form::Json.value_at(text, &ENTRY)?;
    Ok(held.as_ref().map(starts_pinned))
}

pub(super) fn without_the_pinned_server(text: &str) -> Result<String, Unfit> {
    match starts_the_pinned_server(text)? {
        Some(true) => without_the_server_and_what_it_leaves_empty(Form::Json, text, &ENTRY),
        _ => Ok(text.to_owned()),
    }
}

fn starts_a_plain_wf(entry: &Value) -> bool {
    let Some(members) = entry.as_object() else {
        return false;
    };
    let says_nothing_more = members.iter().all(|(key, value)| match key.as_str() {
        "command" | "args" => true,
        "type" => value == "stdio",
        "env" => *value == json!({}),
        _ => false,
    });
    let program = entry["command"].as_str().map(Path::new);
    let runs_wf = program
        .and_then(Path::file_name)
        .is_some_and(|name| name == "wf")
        && entry["args"] == json!(["mcp"]);
    says_nothing_more && (runs_wf || starts_pinned(entry))
}

fn starts_a_repositorys_harness(entry: &Value) -> bool {
    starts_a_plain_wf(entry) || entry["args"][1].as_str().is_some_and(is_a_start_line)
}

impl Install {
    pub(crate) fn that_wrote_the_entry_in(top: &Path) -> Option<Install> {
        let text = std::fs::read_to_string(top.join(MCP_JSON)).ok()?;
        let entry = Form::Json.value_at(&text, &ENTRY).ok()??;
        let (name, launcher) = name_and_launcher(entry["args"][1].as_str()?)?;
        let manifest = Path::new(launcher).with_file_name("Cargo.toml");
        let install = Install::new(name, manifest.to_str()?, name).ok()?;
        Some(install.beside_this_persons_own_settings())
    }

    pub(super) fn without_its_mcp_entry(&self, top: &Path, text: &str) -> Result<String, Unfit> {
        match Form::Json.value_at(text, &ENTRY)? {
            Some(held) if self.wrote(top, &held) => {
                without_the_server_and_what_it_leaves_empty(Form::Json, text, &ENTRY)
            }
            _ => Ok(text.to_owned()),
        }
    }

    pub fn mcp_entry(&self) -> Value {
        self.entry_for_submodules(true)
    }

    fn entry_on_the_path(&self) -> Value {
        json!({ "command": self.name, "args": ["mcp"] })
    }

    pub(super) fn entry_that_names_its_launcher(&self, top: &str) -> Value {
        if self.is_on_the_path() {
            return self.entry_on_the_path();
        }
        let launcher = format!("{top}{}", self.launcher_path().display());
        json!({ "command": "sh", "args": [launcher] })
    }

    fn entry_for_submodules(&self, submodules: bool) -> Value {
        if self.is_on_the_path() {
            return self.entry_on_the_path();
        }
        let launcher = self.launcher_path().display().to_string();
        json!({ "command": "sh", "args": ["-c", start_line(&self.name, &launcher, submodules)] })
    }

    pub(super) fn entry_for_checkout(&self, top: &Path, held: &Value) -> Value {
        if !top.join(".gitmodules").exists() {
            let earlier = self.entry_for_submodules(false);
            if held["args"] == earlier["args"] {
                return earlier;
            }
        }
        self.mcp_entry()
    }

    pub(super) fn wrote(&self, top: &Path, entry: &Value) -> bool {
        if self.is_on_the_path() {
            let ours = self.entry_on_the_path();
            return entry["command"] == ours["command"] && entry["args"] == ours["args"];
        }
        let args: Option<Vec<&str>> = entry["args"]
            .as_array()
            .and_then(|args| args.iter().map(Value::as_str).collect());
        match (entry["command"].as_str(), args.as_deref()) {
            (Some("sh"), Some(["-c", line])) => is_a_start_line(line),
            (Some("sh"), Some([launcher])) => {
                Path::new(launcher) == self.launcher_path()
                    || is_a_launchers_path(launcher) && has_the_launchers_mark(&top.join(launcher))
            }
            (
                Some("cargo"),
                Some(
                    [
                        "run",
                        "-q",
                        "--release",
                        "--manifest-path",
                        manifest,
                        "--bin",
                        bin,
                        "--",
                        "mcp",
                    ],
                ),
            ) => *manifest == self.manifest || *bin == self.bin,
            _ => false,
        }
    }

    fn may_replace(&self, top: &Path, entry: &Value) -> bool {
        self.wrote(top, entry) || !self.is_on_the_path() && starts_a_plain_wf(entry)
    }

    pub(super) fn says_to_install(&self) -> String {
        format!("{} mcp --install", self.name)
    }

    pub(super) fn not_ours(
        &self,
        path: &Path,
        command: Option<&str>,
        run_again: &str,
    ) -> anyhow::Error {
        let runs = command.map_or_else(
            || String::from("starts no command"),
            |command| format!("runs {command:?}"),
        );
        anyhow::anyhow!(
            "{} has a server named {MCP_SERVER:?} that {runs} and that mcp --install did not write, so it leaves it: rename or remove that server, then run `{run_again}` again",
            path.display()
        )
    }

    pub(super) fn plan_mcp_json(&self, top: &Path, run_again: &str) -> anyhow::Result<Planned> {
        let path = top.join(MCP_JSON);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let refused = |unfit| refused(&path, ENTRY[0], unfit);
        let held = Form::Json.value_at(&text, &ENTRY).map_err(refused)?;
        let entry = self.entry_for_checkout(top, held.as_ref().unwrap_or(&Value::Null));
        let done = match held {
            None => Written::Added,
            Some(found) if found == entry => Written::Unchanged,
            Some(found) if self.may_replace(top, &found) => Written::Updated,
            Some(found) if self.is_on_the_path() && starts_a_repositorys_harness(&found) => {
                anyhow::bail!(
                    "{} starts a harness of this repository's own, so it leaves it: have that harness's factory call what {} registers, so that one server gives both",
                    path.display(),
                    self.name
                );
            }
            Some(found) => {
                return Err(self.not_ours(&path, found["command"].as_str(), run_again));
            }
        };
        let text = Form::Json.with(&text, &ENTRY, &entry).map_err(refused)?;
        Ok(Planned {
            path,
            done,
            text,
            executable: false,
        })
    }

    pub fn has_its_mcp_entry(&self, top: &Path) -> bool {
        self.checks_repo(top).is_ok()
            && std::fs::read_to_string(top.join(MCP_JSON)).is_ok_and(|text| {
                Form::Json
                    .value_at(&text, &ENTRY)
                    .ok()
                    .flatten()
                    .is_some_and(|entry| entry == self.mcp_entry() || self.wrote(top, &entry))
            })
    }

    pub fn mcp_json_drift(&self, top: &Path) -> Option<McpJsonDrift> {
        self.checks_repo(top).ok()?;
        let found = match std::fs::read_to_string(top.join(MCP_JSON)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Found::NoFile,
            Err(_) => Found::Unreadable,
            Ok(text) => match Form::Json.value_at(&text, &ENTRY) {
                Err(Unfit::NotJson(_)) => Found::NotJson,
                Err(Unfit::Twice { .. }) => Found::Twice,
                Err(Unfit::NotAnObject { .. } | Unfit::NotAList { .. }) | Ok(None) => {
                    Found::NoEntry
                }
                Ok(Some(entry)) if entry == self.entry_for_checkout(top, &entry) => {
                    if self.is_on_the_path()
                        || std::fs::read(top.join(self.launcher_path()))
                            .is_ok_and(|held| held == self.launcher().as_bytes())
                    {
                        return None;
                    }
                    Found::OtherLauncher
                }
                Ok(Some(entry)) if self.may_replace(top, &entry) => Found::Differs,
                Ok(Some(_)) => Found::NotOurs,
            },
        };
        Some(McpJsonDrift {
            found,
            run: self.says_to_install(),
        })
    }
}

pub(super) fn refused(path: &Path, servers: &str, unfit: Unfit) -> anyhow::Error {
    let at = path.display();
    let said = match &unfit {
        Unfit::NotJson(_) => format!(
            "{at} is not JSON, so mcp --install leaves it: mend it or move it away, then run it again"
        ),
        Unfit::NotAnObject { at: key } if key.is_empty() => format!(
            "{at} holds no object at its top, so mcp --install leaves it: make it {{\"{servers}\": {{}}}}"
        ),
        Unfit::NotAnObject { at: key } => {
            format!("{at}'s {key} is not an object, so mcp --install leaves it: make it one")
        }
        Unfit::NotAList { at: key } => {
            format!("{at}'s {key} is not a list, so mcp --install leaves it: make it one")
        }
        Unfit::Twice { key } => format!(
            "{at} holds the key {key:?} twice in one object, so mcp --install leaves it: keep one of them, then run it again"
        ),
    };
    anyhow::Error::new(unfit).context(said)
}

fn has_the_launchers_mark(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| {
        String::from_utf8_lossy(&bytes)
            .lines()
            .nth(1)
            .is_some_and(|line| line.starts_with(LAUNCHER_MARK))
    })
}
