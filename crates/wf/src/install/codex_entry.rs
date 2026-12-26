use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;
use serde_json::{Value, json};

use super::hooks::CODEX_HOOKS;
use super::toml_in_place::{self, Unfit};
use super::{Found, Install, MCP_SERVER, Planned, Written, drift_line};
use crate::output::Render;

pub const CODEX_FOLDER: &str = ".codex";
pub const CODEX_CONFIG: &str = ".codex/config.toml";
const ENTRY: [&str; 2] = ["mcp_servers", MCP_SERVER];
const COMMAND: &str = "command";
const ENV_VARS: &str = "env_vars";
const PROGRAMS_WF_STARTS_READ: [&str; 4] = [
    "SSH_AUTH_SOCK",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "XDG_CACHE_HOME",
];

const CODEX_ALWAYS_PASSES: [&str; 6] = ["HOME", "PATH", "SHELL", "USER", "LANG", "LOGNAME"];
const LINKS_FOLLOWED: u8 = 40;

pub(super) fn passed_on(of_jobs: &[String]) -> Vec<&str> {
    let mut names: Vec<&str> = lane::CODEX_SERVER_ENV
        .into_iter()
        .chain([lane::T3_THREAD_VAR, lane::T3_HOME_VAR])
        .chain([lane::GITHUB_FILE_ENV, lane::USAGE_FILE_ENV])
        .chain(lane::SIGN_IN_ENV)
        .chain(PROGRAMS_WF_STARTS_READ)
        .collect();
    let of_jobs = of_jobs.iter().map(String::as_str);
    for name in crate::job::PASSED_THROUGH.iter().copied().chain(of_jobs) {
        if !names.contains(&name) && !CODEX_ALWAYS_PASSES.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn with_all_of(ours: &Value, held: &Value) -> Value {
    let (Some(ours), Some(held)) = (ours.as_array(), held.as_array()) else {
        return ours.clone();
    };
    let missing = ours.iter().filter(|name| !held.contains(name));
    held.iter().chain(missing).cloned().collect()
}

pub fn where_it_is_or_would_be(path: &Path) -> PathBuf {
    followed(path, LINKS_FOLLOWED)
}

fn followed(path: &Path, links_left: u8) -> PathBuf {
    if let Ok(there) = path.canonicalize() {
        return there;
    }
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return path.to_owned();
    };
    match path.read_link() {
        Ok(target) if links_left > 0 => followed(&folder.join(target), links_left - 1),
        _ => followed(folder, links_left).join(name),
    }
}

pub(super) fn is_in_or_linked_from(file: &Path, own_folders: &[PathBuf]) -> bool {
    let there = where_it_is_or_would_be(file);
    own_folders.iter().any(|folder| {
        there.starts_with(where_it_is_or_would_be(folder))
            || file
                .file_name()
                .is_some_and(|name| there == where_it_is_or_would_be(&folder.join(name)))
    })
}

pub(super) fn longer_than_any_wait() -> jiff::SignedDuration {
    lane::MAX_CHECK_WAIT + jiff::SignedDuration::from_mins(1)
}

impl Install {
    fn codex_entry(&self) -> Vec<(&'static str, Value)> {
        let start = self.mcp_entry();
        vec![
            (COMMAND, start["command"].clone()),
            ("args", start["args"].clone()),
            (ENV_VARS, json!(passed_on(&self.job_variables))),
            ("tool_timeout_sec", json!(longer_than_any_wait().as_secs())),
        ]
    }

    fn differing_from_codex_entry(&self, held: &Value) -> Vec<(&'static str, Value)> {
        self.codex_entry()
            .into_iter()
            .map(|(key, ours)| match key {
                ENV_VARS => (key, with_all_of(&ours, &held[key])),
                _ => (key, ours),
            })
            .filter(|(key, wanted)| held[key] != *wanted)
            .collect()
    }

    fn is_a_persons_own(&self, file: &Path) -> bool {
        is_in_or_linked_from(file, &self.codex_homes)
    }

    fn has_a_codex_folder_for_more_than_wfs_hooks(&self, top: &Path) -> bool {
        let folder = top.join(CODEX_FOLDER);
        let hooks = top.join(CODEX_HOOKS);
        let mut held = std::fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|file| file.path());
        let holds_only_hooks =
            held.next().is_some_and(|first| first == hooks) && held.next().is_none();
        folder.is_dir() && !(holds_only_hooks && self.codex_hooks().are_all_there_are_in(top))
    }

    pub(super) fn plan_codex_hooks(&self, top: &Path) -> anyhow::Result<Option<Planned>> {
        if self.is_a_persons_own(&top.join(CODEX_HOOKS)) {
            return Ok(None);
        }
        self.codex_hooks().plan(top).map(Some)
    }

    pub(super) fn plan_codex_config(
        &self,
        top: &Path,
        named: bool,
    ) -> anyhow::Result<Option<Planned>> {
        if !named && !self.has_a_codex_folder_for_more_than_wfs_hooks(top) {
            return Ok(None);
        }
        let path = top.join(CODEX_CONFIG);
        let at = path.display();
        if self.is_a_persons_own(&path) {
            if !named {
                return Ok(None);
            }
            anyhow::bail!(
                "{at} is your own Codex settings and not a project's, so mcp --install leaves it: run it in a checkout whose {CODEX_CONFIG} is a file of its own"
            );
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error).with_context(|| format!("cannot read {at}")),
        };
        let refused = |unfit: Unfit| {
            let said = match &unfit {
                Unfit::NotToml { .. } => format!(
                    "{at} is not TOML, so mcp --install leaves it: mend it or move it away, then run it again"
                ),
                Unfit::NoPlace => format!(
                    "{at} writes its servers in a way mcp --install cannot add to or change without touching other lines, so it leaves it: take out what it says of the server {MCP_SERVER}, put this in, then run `{} mcp --install` again\n{}",
                    self.name,
                    toml_in_place::table(&ENTRY, &self.codex_entry(), "\n")
                ),
            };
            anyhow::Error::new(unfit).context(said)
        };
        let (done, text) = match toml_in_place::value_at(&text, &ENTRY).map_err(refused)? {
            None => (
                Written::Added,
                toml_in_place::with_table(&text, &ENTRY, &self.codex_entry()).map_err(refused)?,
            ),
            Some(held) if self.wrote(top, &held) => {
                let differing = self.differing_from_codex_entry(&held);
                if differing.is_empty() {
                    (Written::Unchanged, text)
                } else {
                    let text = toml_in_place::with_keys(&text, &ENTRY, COMMAND, &differing)
                        .map_err(refused)?;
                    (Written::Updated, text)
                }
            }
            Some(_) => anyhow::bail!(
                "{at} has a server named {MCP_SERVER:?} that mcp --install did not write, so it leaves it: rename or remove that server, then run `{} mcp --install` again",
                self.name
            ),
        };
        Ok(Some(Planned {
            path,
            done,
            text,
            executable: false,
        }))
    }

    pub(super) fn without_the_codex_server(&self, top: &Path, text: &str) -> Result<String, Unfit> {
        match toml_in_place::value_at(text, &ENTRY)? {
            Some(held) if self.wrote(top, &held) => toml_in_place::without_table(text, &ENTRY),
            _ => Ok(text.to_owned()),
        }
    }

    pub(super) fn is_in_a_persons_own_folder(&self, file: &Path) -> bool {
        self.is_a_persons_own(file) || is_in_or_linked_from(file, &self.own_app_folders)
    }

    pub(crate) fn gives_codex_no_server(&self, top: &Path) -> bool {
        match std::fs::read_to_string(top.join(CODEX_CONFIG)) {
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
            Ok(text) => matches!(toml_in_place::value_at(&text, &ENTRY), Ok(None)),
        }
    }

    pub fn codex_drift(&self, top: &Path) -> Option<CodexDrift> {
        self.checks_repo(top).ok()?;
        let path = top.join(CODEX_CONFIG);
        if !self.has_a_codex_folder_for_more_than_wfs_hooks(top) || self.is_a_persons_own(&path) {
            return None;
        }
        let found = match std::fs::read_to_string(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Found::NoFile,
            Err(_) => Found::Unreadable,
            Ok(text) => match toml_in_place::value_at(&text, &ENTRY) {
                Err(_) => Found::NotToml,
                Ok(None) => Found::NoEntry,
                Ok(Some(held)) if !self.wrote(top, &held) => Found::NotOurs,
                Ok(Some(held)) if self.differing_from_codex_entry(&held).is_empty() => return None,
                Ok(Some(_)) => Found::Differs,
            },
        };
        Some(CodexDrift {
            found,
            run: format!("{} mcp --install", self.name),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CodexDrift {
    pub found: Found,
    pub run: String,
}

impl CodexDrift {
    pub fn line(&self) -> String {
        drift_line(
            CODEX_CONFIG,
            self.found,
            "sessions you start here in Codex",
            &self.run,
        )
    }
}

impl Render for CodexDrift {
    fn human(&self) -> String {
        format!("{}\n", self.line())
    }
}

#[derive(Debug, Serialize)]
pub struct CodexInstalled {
    pub path: PathBuf,
    pub done: Written,
}

impl CodexInstalled {
    pub(super) fn line(&self) -> String {
        let path = self.path.display();
        let did = match self.done {
            Written::Added => format!(
                "added the {MCP_SERVER} server to {path}: a Codex session started in the repo from now on gets wf's tools; commit the file"
            ),
            Written::Updated => format!(
                "updated the {MCP_SERVER} server in {path}: a Codex session started in the repo from now on gets the new one; commit the file"
            ),
            Written::Unchanged => {
                format!("{path} already has this {MCP_SERVER} server: nothing changed")
            }
        };
        format!(
            "{did}\nNobody has run this entry in a whole Codex session yet: Codex CLI 0.180.0 started the server from it, with no model\n"
        )
    }
}
