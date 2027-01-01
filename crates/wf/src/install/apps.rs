mod cursor;
mod gemini;
mod opencode;

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;
use serde_json::{Value, json};

use super::asks::Asks;
use super::codex_entry::is_in_or_linked_from;
use super::hooks::HookFile;
use super::json_in_place::{Form, Unfit};
use super::mcp_entry::refused;
use super::taken_out::TakesOut;
use super::{App, HooksInstalled, Install, MCP_SERVER, Planned, Written};
use cursor::Cursor;
use gemini::GeminiCli;
use opencode::OpenCode;

const APPS: [&dyn AgentApp; 3] = [&Cursor, &OpenCode, &GeminiCli];

type Variable<'a> = &'a dyn Fn(&str) -> Option<PathBuf>;

pub(super) trait AgentApp {
    fn app(&self) -> App;
    fn name(&self) -> &'static str;
    fn settings(&self, top: &Path) -> &'static str;
    fn signs_of_use(&self) -> &'static [&'static str];
    fn a_persons_own_folders(&self, variable: Variable) -> Vec<PathBuf>;
    fn shapes(&self, install: &Install, file: &Value) -> Vec<Shape>;
    fn as_in_mcp_json(&self, entry: &Value) -> Value;
    fn to_know(&self) -> &'static str;
    fn hooks(&self, install: &Install) -> Option<HookFile>;
    fn to_know_of_its_hooks(&self) -> &'static str;
    fn tried_in_a_real_session(&self) -> bool;
    fn asks(&self) -> Asks;
}

pub(super) struct Shape {
    servers: &'static [&'static str],
    entry: Value,
}

pub(crate) fn a_persons_own_folders(variable: Variable) -> Vec<PathBuf> {
    APPS.iter()
        .flat_map(|app| app.a_persons_own_folders(variable))
        .filter(|folder| folder.is_absolute())
        .collect()
}

pub(super) struct PlannedFor {
    app: &'static dyn AgentApp,
    pub(super) files: Vec<Planned>,
    settings: PathBuf,
    done: Written,
    hooks: Option<HooksInstalled>,
}

impl PlannedFor {
    pub(super) fn asks(&self) -> Asks {
        self.app.asks()
    }

    pub(super) fn installed(self) -> AppInstalled {
        AppInstalled {
            app: self.app.name(),
            path: self.settings,
            done: self.done,
            hooks: self.hooks,
            to_know_of_its_hooks: self.app.to_know_of_its_hooks(),
            to_know: self.app.to_know(),
            tried_in_a_real_session: self.app.tried_in_a_real_session(),
        }
    }
}

impl Install {
    pub(super) fn plan_apps(&self, top: &Path, named: &[App]) -> anyhow::Result<Vec<PlannedFor>> {
        let mut planned = Vec::new();
        for app in APPS {
            let named = named.contains(&app.app());
            let used = app
                .signs_of_use()
                .iter()
                .any(|sign| top.join(sign).exists());
            if !named && !used {
                continue;
            }
            let path = top.join(app.settings(top));
            if !is_in_or_linked_from(&path, &self.own_app_folders) {
                planned.push(self.plan_app_and_its_hooks(app, top, path)?);
            } else if named {
                anyhow::bail!(
                    "{} is your own {} settings and not a project's, so mcp --install leaves it: run it in a checkout that has a file of its own there",
                    path.display(),
                    app.name()
                );
            }
        }
        Ok(planned)
    }

    fn plan_app_and_its_hooks(
        &self,
        app: &'static dyn AgentApp,
        top: &Path,
        settings: PathBuf,
    ) -> anyhow::Result<PlannedFor> {
        let mut file = self.plan_app(app, top, settings.clone())?;
        let done = file.done;
        let hook_file = app
            .hooks(self)
            .map(|hooks| (top.join(hooks.path), hooks))
            .filter(|(path, _)| !is_in_or_linked_from(path, &self.own_app_folders));
        let Some((path, hooks)) = hook_file else {
            return Ok(PlannedFor {
                app,
                files: vec![file],
                settings,
                done,
                hooks: None,
            });
        };
        let is_the_settings_file = path == settings;
        let before = if is_the_settings_file {
            std::mem::take(&mut file.text)
        } else {
            text_of(&path)?
        };
        let (text, hooks_done) = hooks
            .with_these(&before)
            .map_err(|unfit| refused(&path, "hooks", unfit))?;
        let files = if is_the_settings_file {
            file.text = text;
            if file.done == Written::Unchanged {
                file.done = hooks_done;
            }
            vec![file]
        } else {
            let hook_file = Planned {
                path: path.clone(),
                done: hooks_done,
                text,
                executable: false,
            };
            vec![file, hook_file]
        };
        Ok(PlannedFor {
            app,
            files,
            settings,
            done,
            hooks: Some(HooksInstalled {
                path,
                done: hooks_done,
                launcher: self.hooks_are_answered_by(),
            }),
        })
    }

    fn plan_app(&self, app: &dyn AgentApp, top: &Path, path: PathBuf) -> anyhow::Result<Planned> {
        let mut text = text_of(&path)?;
        let form = Form::JsonWithComments;
        let file = form
            .value(&text)
            .map_err(|unfit| refused(&path, MCP_SERVER, unfit))?;
        let mut done = Written::Unchanged;
        for Shape { servers, entry } in app.shapes(self, &file) {
            let at = [servers, &[MCP_SERVER]].concat();
            let refused = |unfit: Unfit| refused(&path, servers[0], unfit);
            let Some(held) = form.value_at(&text, &at).map_err(refused)? else {
                text = form.with(&text, &at, &entry).map_err(refused)?;
                done = Written::Added;
                continue;
            };
            let as_in_mcp_json = app.as_in_mcp_json(&held);
            if !self.wrote(top, &as_in_mcp_json) {
                return Err(self.not_ours(
                    &path,
                    as_in_mcp_json["command"].as_str(),
                    &self.says_to_install(),
                ));
            }
            for (keys, value) in differing(&entry, &held) {
                text = form
                    .with(&text, &[at.as_slice(), &keys].concat(), value)
                    .map_err(refused)?;
                done = Written::Updated;
            }
        }
        Ok(Planned {
            path,
            done,
            text,
            executable: false,
        })
    }
}

impl Install {
    pub(super) fn files_of_apps<'a>(&'a self, top: &'a Path) -> Vec<(PathBuf, TakesOut<'a>)> {
        let mut files: Vec<(PathBuf, TakesOut<'a>)> = Vec::new();
        for app in APPS {
            files.push((
                PathBuf::from(app.settings(top)),
                Box::new(move |text| Ok(self.without_its_server(app, top, text)?)),
            ));
            if let Some(hooks) = app.hooks(self) {
                files.push((
                    PathBuf::from(hooks.path),
                    Box::new(move |text| Ok(hooks.without_these(text)?)),
                ));
            }
        }
        files
    }

    fn without_its_server(
        &self,
        app: &dyn AgentApp,
        top: &Path,
        text: &str,
    ) -> Result<String, Unfit> {
        let form = Form::JsonWithComments;
        let mut left = text.to_owned();
        for Shape { servers, .. } in app.shapes(self, &form.value(text)?) {
            let at = [servers, &[MCP_SERVER]].concat();
            if let Some(held) = form.value_at(&left, &at)?
                && self.wrote(top, &app.as_in_mcp_json(&held))
            {
                left = without_the_server_and_what_it_leaves_empty(form, &left, &at)?;
            }
        }
        Ok(left)
    }
}

pub(super) fn without_the_server_and_what_it_leaves_empty(
    form: Form,
    text: &str,
    at: &[&str],
) -> Result<String, Unfit> {
    let mut left = form.without(text, at)?;
    for depth in (1..at.len()).rev() {
        if form.value_at(&left, &at[..depth])? == Some(json!({})) {
            left = form.without(&left, &at[..depth])?;
        }
    }
    Ok(left)
}

fn text_of(path: &Path) -> anyhow::Result<String> {
    match std::fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        read => read.with_context(|| format!("cannot read {}", path.display())),
    }
}

fn differing<'a>(ours: &'a Value, held: &Value) -> Vec<(Vec<&'a str>, &'a Value)> {
    match (ours, held) {
        (Value::Object(members), Value::Object(_)) => members
            .iter()
            .flat_map(|(key, ours)| {
                differing(ours, &held[key])
                    .into_iter()
                    .map(move |(below, value)| ([vec![key.as_str()], below].concat(), value))
            })
            .collect(),
        _ if ours == held => Vec::new(),
        _ => vec![(Vec::new(), ours)],
    }
}

#[derive(Debug, Serialize)]
pub struct AppInstalled {
    pub app: &'static str,
    pub path: PathBuf,
    pub done: Written,
    pub to_know: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<HooksInstalled>,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub to_know_of_its_hooks: &'static str,
    pub tried_in_a_real_session: bool,
}

impl AppInstalled {
    pub(super) fn line(&self) -> String {
        let AppInstalled { app, to_know, .. } = self;
        let path = self.path.display();
        let did = match self.done {
            Written::Added => format!(
                "added the {MCP_SERVER} server to {path}: by {app}'s documentation a session started at the top of a checkout from now on gets wf's tools; commit the file"
            ),
            Written::Updated => format!(
                "updated the {MCP_SERVER} server in {path}: by {app}'s documentation a session started at the top of a checkout from now on gets the new one; commit the file"
            ),
            Written::Unchanged => {
                format!("{path} already has this {MCP_SERVER} server: nothing changed")
            }
        };
        let tried = if self.tried_in_a_real_session {
            format!("This entry has run in a real {app} session")
        } else {
            format!(
                "Nobody has run this entry in a real {app} session yet: it is written from the documentation"
            )
        };
        let hooks = self.hooks.as_ref().map(|hooks| self.hooks_line(hooks));
        format!("{did}\n{to_know}\n{tried}\n{}", hooks.unwrap_or_default())
    }

    fn hooks_line(&self, hooks: &HooksInstalled) -> String {
        let AppInstalled {
            app,
            to_know_of_its_hooks,
            ..
        } = self;
        let path = hooks.path.display();
        let launcher = hooks.launcher.display();
        let did = match hooks.done {
            Written::Added => "added",
            Written::Updated => "updated",
            Written::Unchanged => {
                return format!("{path} already has wf's hooks for {app}: nothing changed\n");
            }
        };
        format!(
            "{did} wf's hooks for {app} in {path}, answered by {launcher}: commit the file\n{to_know_of_its_hooks}\nNobody has seen these hooks run in a real {app} session yet: they are written from the documentation\n"
        )
    }
}
