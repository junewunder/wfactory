mod cursor;
mod gemini;
mod opencode;

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;
use serde_json::Value;

use super::codex_entry::is_in_or_linked_from;
use super::json_in_place::{Form, Unfit};
use super::mcp_entry::refused;
use super::{App, Install, MCP_SERVER, Planned, Written};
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
    fn servers(&self) -> &'static [&'static str];
    fn entry(&self, install: &Install) -> Value;
    fn as_in_mcp_json(&self, entry: &Value) -> Value;
    fn to_know(&self) -> &'static str;
    fn tried_in_a_real_session(&self) -> bool;
}

pub(crate) fn a_persons_own_folders(variable: Variable) -> Vec<PathBuf> {
    APPS.iter()
        .flat_map(|app| app.a_persons_own_folders(variable))
        .filter(|folder| folder.is_absolute())
        .collect()
}

pub(super) struct PlannedFor {
    app: &'static dyn AgentApp,
    pub(super) file: Planned,
}

impl PlannedFor {
    pub(super) fn installed(self) -> AppInstalled {
        AppInstalled {
            app: self.app.name(),
            path: self.file.path,
            done: self.file.done,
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
                let file = self.plan_app(app, top, path)?;
                planned.push(PlannedFor { app, file });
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

    fn plan_app(&self, app: &dyn AgentApp, top: &Path, path: PathBuf) -> anyhow::Result<Planned> {
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let form = Form::JsonWithComments;
        let at = [app.servers(), &[MCP_SERVER]].concat();
        let refused = |unfit: Unfit| refused(&path, app.servers()[0], unfit);
        let ours = app.entry(self);
        let (done, text) = match form.value_at(&text, &at).map_err(refused)? {
            None => (
                Written::Added,
                form.with(&text, &at, &ours).map_err(refused)?,
            ),
            Some(held) => {
                let as_in_mcp_json = app.as_in_mcp_json(&held);
                if !self.wrote(top, &as_in_mcp_json) {
                    return Err(self.not_ours(&path, as_in_mcp_json["command"].as_str()));
                }
                let differing = differing(&ours, &held);
                let done = if differing.is_empty() {
                    Written::Unchanged
                } else {
                    Written::Updated
                };
                let text = differing
                    .iter()
                    .try_fold(text, |text, (keys, value)| {
                        form.with(&text, &[at.as_slice(), keys].concat(), value)
                    })
                    .map_err(refused)?;
                (done, text)
            }
        };
        Ok(Planned {
            path,
            done,
            text,
            executable: false,
        })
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
        format!("{did}\n{to_know}\n{tried}\n")
    }
}
