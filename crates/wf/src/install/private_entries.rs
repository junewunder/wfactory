use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};

use super::apps::without_the_server_and_what_it_leaves_empty;
use super::codex_entry::{longer_than_any_wait, passed_on};
use super::json_in_place::{Form, is_an_empty_object};
use super::pinned::{PINNED_LAUNCHER, PINNED_LAUNCHER_MARK, Pinned};
use super::{CODEX_FOLDER, MCP_SERVER, toml_in_place};
use crate::mcp::{METHOD_NOT_FOUND, PROTOCOL_VERSIONS};

const CLAUDE_RECORD: &str = ".claude.json";
const CLAUDE_FOLDER: &str = ".claude";
const CODEX_SETTINGS: &str = "config.toml";
const CODEX_SCRIPT: &str = "wf-private.sh";
const CODEX_SCRIPT_MARK: &str = "# wf's private harnesses for Codex, written by wf setup --private";
const ENABLED_TOOLS: &str = "enabled_tools";
const DISABLED_TOOLS: &str = "disabled_tools";
const CODEX_ENTRY: [&str; 2] = ["mcp_servers", MCP_SERVER];
const PATH_LAUNCHER_MARK: &str =
    "# wf's launcher of a private harness, written by wf setup --private";
const GET_AT_THE_TOP: &str = "sh wf.sh get\\` at the top of the repository";
const GET_IN_PRIVATE: &str = "sh .wf/private/wf.sh get\\` at the top of the main checkout";
const FOR_ITS_OWNER_ALONE: u32 = 0o600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum OwnApp {
    ClaudeCode,
    Codex,
}

impl OwnApp {
    pub(crate) fn name(self) -> &'static str {
        match self {
            OwnApp::ClaudeCode => "Claude Code",
            OwnApp::Codex => "Codex",
        }
    }

    pub(crate) fn word(self) -> &'static str {
        match self {
            OwnApp::ClaudeCode => "claude-code",
            OwnApp::Codex => "codex",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct OwnSettings {
    claude_records: Vec<PathBuf>,
    claude_folders: Vec<PathBuf>,
    codex_homes: Vec<PathBuf>,
}

#[derive(Debug)]
pub(crate) struct Edit {
    pub(crate) app: OwnApp,
    pub(crate) path: PathBuf,
    pub(crate) is_a_script: bool,
    now: Option<String>,
    becomes: Option<String>,
}

impl Edit {
    pub(crate) fn of_a_skill(app: OwnApp, path: &Path, now: Option<String>, text: &str) -> Edit {
        Edit {
            app,
            path: path.to_owned(),
            is_a_script: false,
            now,
            becomes: Some(text.to_owned()),
        }
    }

    pub(crate) fn changes(&self) -> bool {
        self.now != self.becomes
    }

    pub(crate) fn removes_the_file(&self) -> bool {
        self.becomes.is_none()
    }

    pub(crate) fn make(&self) -> anyhow::Result<()> {
        if !self.changes() {
            return Ok(());
        }
        let cannot = || format!("cannot write {}", self.path.display());
        let held = text_of(&self.path)?;
        ensure!(
            held == self.now,
            "{} changed while it was being edited, so it was left: run this again",
            self.path.display()
        );
        let file = self.path.canonicalize();
        let file = file.as_deref().unwrap_or(&self.path);
        let Some(text) = &self.becomes else {
            return std::fs::remove_file(file).with_context(cannot);
        };
        let folder = file.parent().with_context(cannot)?;
        std::fs::create_dir_all(folder).with_context(cannot)?;
        let mode = file
            .metadata()
            .map_or(FOR_ITS_OWNER_ALONE, |held| held.permissions().mode());
        let mut whole = tempfile::NamedTempFile::new_in(folder).with_context(cannot)?;
        whole.write_all(text.as_bytes()).with_context(cannot)?;
        whole
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(mode))
            .with_context(cannot)?;
        whole.persist(file).with_context(cannot)?;
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct SkillFile {
    pub(crate) app: OwnApp,
    pub(crate) path: PathBuf,
    pub(crate) link: Option<PathBuf>,
}

#[derive(Debug)]
pub(crate) enum PrivateServer {
    Stands { entry: Value, evidence: String },
    SetUpAgainWritesIt { evidence: String },
    ChangedByHand { evidence: String, first: String },
}

impl PrivateServer {
    fn is_missing(evidence: String) -> PrivateServer {
        PrivateServer::SetUpAgainWritesIt { evidence }
    }

    fn is_another(settings: &Path, starts: &Path) -> PrivateServer {
        PrivateServer::ChangedByHand {
            evidence: format!(
                "the {MCP_SERVER} server in {} does not start {} as setup --private writes it, so it may serve another checkout",
                settings.display(),
                starts.display()
            ),
            first: format!("rename or remove that server in {}", settings.display()),
        }
    }

    fn sets_variables(settings: &Path, entry: &Value) -> Option<PrivateServer> {
        let names = match &entry["env"] {
            Value::Null => return None,
            Value::Object(set) if set.is_empty() => return None,
            Value::Object(set) => set
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            _ => String::from("something that is no table"),
        };
        Some(PrivateServer::ChangedByHand {
            evidence: format!(
                "env in the {MCP_SERVER} server of {} sets {names}, which setup --private does not write and which can change what the server starts",
                settings.display()
            ),
            first: format!("take env out of that server in {}", settings.display()),
        })
    }

    fn withholds(settings: &Path, entry: &Value, tool: &str) -> Option<PrivateServer> {
        let names_it = |key: &str| {
            entry[key]
                .as_array()
                .is_some_and(|names| names.iter().any(|name| name == tool))
        };
        let of_the_server = format!("in the {MCP_SERVER} server of {}", settings.display());
        let (evidence, first) = if names_it(DISABLED_TOOLS) {
            (
                format!("{DISABLED_TOOLS} {of_the_server} names {tool}"),
                format!("take {tool} out of {DISABLED_TOOLS}"),
            )
        } else if !entry[ENABLED_TOOLS].is_null() && !names_it(ENABLED_TOOLS) {
            (
                format!("{ENABLED_TOOLS} {of_the_server} does not name {tool}"),
                format!("add {tool} to {ENABLED_TOOLS}"),
            )
        } else {
            return None;
        };
        Some(PrivateServer::ChangedByHand {
            evidence: format!("{evidence}, so a session cannot call it"),
            first: format!("{first} {of_the_server}"),
        })
    }
}

fn each_once(first: Option<PathBuf>, second: Option<PathBuf>) -> Vec<PathBuf> {
    let second = second.filter(|second| first.as_ref() != Some(second));
    first.into_iter().chain(second).collect()
}

pub(crate) fn text_of(path: &Path) -> anyhow::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn in_words(path: &Path) -> anyhow::Result<&str> {
    path.to_str()
        .filter(|path| !path.contains('\n'))
        .with_context(|| {
            format!(
                "{} holds a character that an agent app's settings cannot name",
                path.display()
            )
        })
}

fn another_server(path: &Path) -> anyhow::Error {
    anyhow::anyhow!(
        "{} already has a server named {MCP_SERVER:?} that setup --private did not write, so nothing was set up: rename or remove that server, then run it again",
        path.display()
    )
}

fn cannot_edit(path: &Path) -> String {
    format!(
        "{} cannot be edited in place: mend it, then run this again",
        path.display()
    )
}

fn cannot_read(path: &Path) -> String {
    format!("the servers in {} cannot be read", path.display())
}

fn codex_start(script: &Path) -> anyhow::Result<Value> {
    Ok(json!({ "command": "sh", "args": [in_words(script)?] }))
}

fn claude_entry(folder: &Path) -> anyhow::Result<Value> {
    let launcher = folder.join(PINNED_LAUNCHER);
    Ok(json!({
        "type": "stdio",
        "command": "sh",
        "args": [in_words(&launcher)?, "mcp"],
        "env": {},
    }))
}

fn is_the_same_start(held: &Value, ours: &Value) -> bool {
    held["command"] == ours["command"] && held["args"] == ours["args"]
}

fn serves_line(folder: &Path) -> anyhow::Result<String> {
    Ok(format!(
        "serves {}",
        lane::shell_join(&[in_words(folder)?.to_owned()])
    ))
}

fn served_in(script: &str) -> Vec<String> {
    let lines = script.lines().filter(|line| line.starts_with("serves "));
    lines.map(str::to_owned).collect()
}

fn codex_script(serves: &[String]) -> String {
    [
        ("@FIND_HARNESS@", crate::logging::FIND_HARNESS),
        ("@STAND_IN@", include_str!("stand_in.sh")),
        ("@MARK@", CODEX_SCRIPT_MARK),
        ("@NAME@", MCP_SERVER),
        ("@VERSION@", PROTOCOL_VERSIONS[0]),
        ("@METHOD_NOT_FOUND@", &METHOD_NOT_FOUND.to_string()),
        ("@SERVES@", &serves.join("\n")),
    ]
    .into_iter()
    .fold(
        git_places::filled_in(include_str!("private_codex.sh")),
        |script, (blank, filled)| script.replace(blank, filled),
    )
}

impl OwnSettings {
    pub(crate) fn of_this_person() -> OwnSettings {
        let set = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|folder| folder.is_absolute())
        };
        let home = set("HOME");
        let of_claude = set(lane::CONFIG_DIR_VAR);
        let in_home = |name: &str| home.as_ref().map(|home| home.join(name));
        let record = of_claude.as_ref().map(|folder| folder.join(CLAUDE_RECORD));
        OwnSettings {
            claude_records: each_once(record, in_home(CLAUDE_RECORD)),
            claude_folders: each_once(of_claude, in_home(CLAUDE_FOLDER)),
            codex_homes: each_once(set("CODEX_HOME"), in_home(CODEX_FOLDER)),
        }
    }

    fn apps_used(&self) -> Vec<OwnApp> {
        let claude = self
            .claude_records
            .first()
            .is_some_and(|file| file.is_file())
            || self
                .claude_folders
                .first()
                .is_some_and(|folder| folder.is_dir());
        let codex = self.codex_homes.first().is_some_and(|home| home.is_dir());
        [(OwnApp::ClaudeCode, claude), (OwnApp::Codex, codex)]
            .into_iter()
            .filter_map(|(app, is_used)| is_used.then_some(app))
            .collect()
    }

    fn apps_of(&self, named: &[OwnApp]) -> anyhow::Result<Vec<OwnApp>> {
        let apps = if named.is_empty() {
            self.apps_used()
        } else {
            named.to_vec()
        };
        ensure!(
            !apps.is_empty(),
            "nothing was set up: neither Claude Code nor Codex has settings on this machine: name the one you use with --app claude-code or --app codex"
        );
        Ok(apps)
    }

    pub(crate) fn skill_files(
        &self,
        named: &[OwnApp],
        skill: &str,
    ) -> anyhow::Result<Vec<SkillFile>> {
        self.apps_of(named)?
            .into_iter()
            .map(|app| {
                let folders = match app {
                    OwnApp::ClaudeCode => &self.claude_folders,
                    OwnApp::Codex => &self.codex_homes,
                };
                let folder = folders
                    .first()
                    .with_context(|| {
                        format!("{} has no folder for its settings: set HOME", app.name())
                    })?
                    .join("skills")
                    .join(skill);
                let path = folder.join("SKILL.md");
                let link = [&folder, &path]
                    .into_iter()
                    .find_map(|place| std::fs::read_link(place).ok());
                Ok(SkillFile { app, path, link })
            })
            .collect()
    }

    pub(crate) fn with_the_server(
        &self,
        main: &Path,
        folder: &Path,
        named: &[OwnApp],
    ) -> anyhow::Result<Vec<Edit>> {
        let apps = self.apps_of(named)?;
        let mut edits = Vec::new();
        if apps.contains(&OwnApp::ClaudeCode) {
            edits.push(self.added_to_claude(main, folder)?);
        }
        if apps.contains(&OwnApp::Codex) {
            edits.extend(self.added_to_codex(folder)?);
        }
        Ok(edits)
    }

    fn added_to_claude(&self, main: &Path, folder: &Path) -> anyhow::Result<Edit> {
        let path = self.claude_records.first().context("HOME is not set")?;
        let now = text_of(path)?;
        let text = now.clone().unwrap_or_default();
        let at = ["projects", in_words(main)?, "mcpServers", MCP_SERVER];
        let entry = claude_entry(folder)?;
        let held = Form::Json
            .value_at(&text, &at)
            .with_context(|| cannot_edit(path))?;
        let becomes = match held {
            Some(held) if is_the_same_start(&held, &entry) => text,
            Some(_) => return Err(another_server(path)),
            None => Form::Json
                .with(&text, &at, &entry)
                .with_context(|| cannot_edit(path))?,
        };
        Ok(Edit {
            app: OwnApp::ClaudeCode,
            path: path.clone(),
            is_a_script: false,
            now,
            becomes: Some(becomes),
        })
    }

    fn added_to_codex(&self, folder: &Path) -> anyhow::Result<[Edit; 2]> {
        let home = self.codex_homes.first().context("HOME is not set")?;
        let (settings, script) = (home.join(CODEX_SETTINGS), home.join(CODEX_SCRIPT));
        let held_script = text_of(&script)?;
        if let Some(held) = &held_script
            && held.lines().nth(1) != Some(CODEX_SCRIPT_MARK)
        {
            bail!(
                "{} is there and wf did not write it, so nothing was set up: move it away, then run this again",
                script.display()
            );
        }
        let mut serves = served_in(held_script.as_deref().unwrap_or_default());
        let line = serves_line(folder)?;
        if !serves.contains(&line) {
            serves.push(line);
        }
        let now = text_of(&settings)?;
        let text = now.clone().unwrap_or_default();
        let start = codex_start(&script)?;
        let held =
            toml_in_place::value_at(&text, &CODEX_ENTRY).with_context(|| cannot_edit(&settings))?;
        let becomes = match held {
            Some(held) if is_the_same_start(&held, &start) => text,
            Some(_) => return Err(another_server(&settings)),
            None => {
                let entry = [
                    ("command", start["command"].clone()),
                    ("args", start["args"].clone()),
                    ("env_vars", json!(passed_on(&[]))),
                    ("tool_timeout_sec", json!(longer_than_any_wait().as_secs())),
                ];
                toml_in_place::with_table(&text, &CODEX_ENTRY, &entry)
                    .with_context(|| cannot_edit(&settings))?
            }
        };
        Ok([
            Edit {
                app: OwnApp::Codex,
                path: script,
                is_a_script: true,
                now: held_script,
                becomes: Some(codex_script(&serves)),
            },
            Edit {
                app: OwnApp::Codex,
                path: settings,
                is_a_script: false,
                now,
                becomes: Some(becomes),
            },
        ])
    }

    pub(crate) fn private_server(
        &self,
        app: OwnApp,
        main: &Path,
        folder: &Path,
        needed_tools: &[&str],
    ) -> anyhow::Result<PrivateServer> {
        let found = match app {
            OwnApp::ClaudeCode => self.server_of_claude(main, folder)?,
            OwnApp::Codex => self.server_of_codex(folder, needed_tools)?,
        };
        let launcher = folder.join(PINNED_LAUNCHER);
        Ok(match found {
            PrivateServer::Stands { .. } if !launcher.is_file() => PrivateServer::is_missing(
                format!("there is no {}, which it starts", launcher.display()),
            ),
            found => found,
        })
    }

    fn server_of_claude(&self, main: &Path, folder: &Path) -> anyhow::Result<PrivateServer> {
        let path = self.claude_records.first().context("HOME is not set")?;
        let text = text_of(path)?.unwrap_or_default();
        let at = ["projects", in_words(main)?, "mcpServers", MCP_SERVER];
        let held = Form::Json
            .value_at(&text, &at)
            .with_context(|| cannot_read(path))?;
        let launcher = folder.join(PINNED_LAUNCHER);
        Ok(match held {
            None => PrivateServer::is_missing(format!(
                "{} has no {MCP_SERVER} server for {}",
                path.display(),
                main.display()
            )),
            Some(held) if !is_the_same_start(&held, &claude_entry(folder)?) => {
                PrivateServer::is_another(path, &launcher)
            }
            Some(entry) => {
                PrivateServer::sets_variables(path, &entry).unwrap_or(PrivateServer::Stands {
                    entry,
                    evidence: format!("{} starts {}", path.display(), launcher.display()),
                })
            }
        })
    }

    fn server_of_codex(
        &self,
        folder: &Path,
        needed_tools: &[&str],
    ) -> anyhow::Result<PrivateServer> {
        let home = self.codex_homes.first().context("HOME is not set")?;
        let (settings, script) = (home.join(CODEX_SETTINGS), home.join(CODEX_SCRIPT));
        let text = text_of(&settings)?.unwrap_or_default();
        let held =
            toml_in_place::value_at(&text, &CODEX_ENTRY).with_context(|| cannot_read(&settings))?;
        let Some(entry) = held else {
            return Ok(PrivateServer::is_missing(format!(
                "{} has no {MCP_SERVER} server",
                settings.display()
            )));
        };
        if !is_the_same_start(&entry, &codex_start(&script)?) {
            return Ok(PrivateServer::is_another(&settings, &script));
        }
        let hinders = [
            (entry["enabled"] == false, "enabled", "turns it off"),
            (!entry["cwd"].is_null(), "cwd", "starts it in one folder"),
        ];
        if let Some((_, key, does)) = hinders.into_iter().find(|(is_set, ..)| *is_set) {
            return Ok(PrivateServer::ChangedByHand {
                evidence: format!(
                    "{key} in the {MCP_SERVER} server of {} {does}, whichever checkout a session is in",
                    settings.display()
                ),
                first: format!("take that {key} out"),
            });
        }
        let withheld = || {
            needed_tools
                .iter()
                .find_map(|tool| PrivateServer::withholds(&settings, &entry, tool))
        };
        if let Some(changed) = PrivateServer::sets_variables(&settings, &entry).or_else(withheld) {
            return Ok(changed);
        }
        let Some(held) = text_of(&script)? else {
            return Ok(PrivateServer::is_missing(format!(
                "{} starts {}, which is missing",
                settings.display(),
                script.display()
            )));
        };
        if held.lines().nth(1) != Some(CODEX_SCRIPT_MARK) {
            return Ok(PrivateServer::ChangedByHand {
                evidence: format!("wf did not write {}", script.display()),
                first: format!("move {} away", script.display()),
            });
        }
        if !served_in(&held).contains(&serves_line(folder)?) {
            return Ok(PrivateServer::is_missing(format!(
                "{} does not list {}, so it offers nothing here",
                script.display(),
                folder.display()
            )));
        }
        Ok(PrivateServer::Stands {
            entry,
            evidence: format!(
                "{} starts {}, which lists {}",
                settings.display(),
                script.display(),
                folder.display()
            ),
        })
    }

    pub(crate) fn without_private_servers(&self, only: Option<&Path>) -> anyhow::Result<Vec<Edit>> {
        let mut edits = Vec::new();
        for path in &self.claude_records {
            edits.extend(taken_from_claude(path, only)?);
        }
        let folder = only.map(crate::own_harness::folder_of);
        for home in &self.codex_homes {
            edits.extend(taken_from_codex(home, folder.as_deref())?);
        }
        Ok(edits)
    }
}

fn taken_from_claude(path: &Path, only: Option<&Path>) -> anyhow::Result<Option<Edit>> {
    let Some(text) = text_of(path)?.filter(|text| text.contains(PINNED_LAUNCHER)) else {
        return Ok(None);
    };
    let projects = Form::Json
        .value_at(&text, &["projects"])
        .with_context(|| cannot_edit(path))?;
    let Some(Value::Object(projects)) = projects else {
        return Ok(None);
    };
    let mut left = text.clone();
    for (main, project) in projects {
        let folder = crate::own_harness::folder_of(Path::new(&main));
        if only.is_some_and(|top| top != Path::new(&main)) {
            continue;
        }
        let held = &project["mcpServers"][MCP_SERVER];
        if !is_the_same_start(held, &claude_entry(&folder)?) {
            continue;
        }
        let at = ["projects", &main, "mcpServers", MCP_SERVER];
        left = without_the_server_and_what_it_leaves_empty(Form::Json, &left, &at)
            .with_context(|| cannot_edit(path))?;
    }
    if left == text {
        return Ok(None);
    }
    Ok(Some(Edit {
        app: OwnApp::ClaudeCode,
        path: path.to_owned(),
        is_a_script: false,
        now: Some(text),
        becomes: (!is_an_empty_object(&left)).then_some(left),
    }))
}

fn taken_from_codex(home: &Path, folder: Option<&Path>) -> anyhow::Result<Vec<Edit>> {
    let (settings, script) = (home.join(CODEX_SETTINGS), home.join(CODEX_SCRIPT));
    let Some(held) =
        text_of(&script)?.filter(|text| text.lines().nth(1) == Some(CODEX_SCRIPT_MARK))
    else {
        return Ok(Vec::new());
    };
    let mut serves = served_in(&held);
    if let Some(folder) = folder {
        let Ok(line) = serves_line(folder) else {
            return Ok(Vec::new());
        };
        if !serves.contains(&line) {
            return Ok(Vec::new());
        }
        serves.retain(|other| *other != line);
    } else {
        serves.clear();
    }
    let mut edits = Vec::new();
    if serves.is_empty()
        && let Some(text) = text_of(&settings)?
    {
        let start = codex_start(&script)?;
        let entry =
            toml_in_place::value_at(&text, &CODEX_ENTRY).with_context(|| cannot_edit(&settings))?;
        if entry.is_some_and(|held| is_the_same_start(&held, &start)) {
            let left = toml_in_place::without_table(&text, &CODEX_ENTRY)
                .with_context(|| cannot_edit(&settings))?;
            edits.push(Edit {
                app: OwnApp::Codex,
                path: settings,
                is_a_script: false,
                now: Some(text),
                becomes: (!left.trim().is_empty()).then_some(left),
            });
        }
    }
    edits.push(Edit {
        app: OwnApp::Codex,
        path: script,
        is_a_script: true,
        now: Some(held),
        becomes: (!serves.is_empty()).then(|| codex_script(&serves)),
    });
    Ok(edits)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrivateLauncher {
    text: String,
}

impl PrivateLauncher {
    pub(crate) fn for_checksums(file: &Path) -> anyhow::Result<PrivateLauncher> {
        let listed = std::fs::read_to_string(file)
            .with_context(|| format!("cannot read {}", file.display()))?;
        let pinned = Pinned::from_checksums(&listed)
            .with_context(|| format!("{} pins nothing", file.display()))?;
        Ok(PrivateLauncher {
            text: pinned.launcher().replace(GET_AT_THE_TOP, GET_IN_PRIVATE),
        })
    }

    pub(crate) fn of_the_program(program: &Path) -> anyhow::Result<PrivateLauncher> {
        let program = lane::shell_join(&[in_words(program)?.to_owned()]);
        Ok(PrivateLauncher {
            text: include_str!("private_launcher.sh")
                .replace("@MARK@", PATH_LAUNCHER_MARK)
                .replace("@PROGRAM@", &program),
        })
    }

    pub(crate) fn kept_in(folder: &Path) -> anyhow::Result<Option<PrivateLauncher>> {
        let held = text_of(&folder.join(PINNED_LAUNCHER))?;
        Ok(held.map(|text| PrivateLauncher { text }))
    }

    pub(crate) fn pins_a_release(&self) -> bool {
        self.text.lines().nth(1) == Some(PINNED_LAUNCHER_MARK)
    }

    pub(crate) fn for_the_top_of_a_repository(&self) -> String {
        self.text.replace(GET_IN_PRIVATE, GET_AT_THE_TOP)
    }

    pub(crate) fn write_in(&self, folder: &Path) -> anyhow::Result<()> {
        write_launcher(&folder.join(PINNED_LAUNCHER), &self.text)
    }
}

pub(crate) fn write_launcher(path: &Path, text: &str) -> anyhow::Result<()> {
    super::replace(path, text, true)
}
