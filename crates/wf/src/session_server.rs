use std::path::Path;

use jiff::Timestamp;
use lane::OwnerScope;
use os::Process;
use serde::{Deserialize, Serialize};

use crate::hook::kept::KeptForSession;
use crate::mcp::OwnerSession;

const DIR: &str = "session-servers";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionServer {
    pub process: Process,
    ended_for_a_newer_build: bool,
    #[serde(default)]
    pub served_as: Option<ServedAs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServedAs {
    pub servers: Vec<String>,
    pub holder: Option<String>,
    #[serde(default)]
    pub waits_for_a_call_to_name_it: bool,
}

impl ServedAs {
    pub fn of(scope: &OwnerScope) -> ServedAs {
        ServedAs {
            servers: scope
                .took_over_from
                .iter()
                .chain([&scope.server])
                .cloned()
                .collect(),
            holder: scope.holder.clone(),
            waits_for_a_call_to_name_it: false,
        }
    }

    pub fn by(owner: &OwnerSession) -> ServedAs {
        ServedAs {
            waits_for_a_call_to_name_it: owner.ids.wait_for_a_call_to_name_them(),
            ..ServedAs::of(&owner.scope)
        }
    }

    pub fn to_the_app(app: Process, state_dir: &Path) -> anyhow::Result<Option<ServedAs>> {
        Ok(SessionServer::started_by(app, state_dir)?
            .filter(|server| server.stands() == Stands::Serves)
            .and_then(|server| server.served_as))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stands {
    Serves,
    Ended,
    EndedForANewerBuild,
}

impl SessionServer {
    pub(crate) fn any_running_in(state_dir: &Path) -> anyhow::Result<bool> {
        let entries = match std::fs::read_dir(state_dir.join(DIR)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            entries => entries?,
        };
        for entry in entries {
            let file = entry?.path();
            if file.extension().is_some_and(|ext| ext == "json") {
                let server: SessionServer = serde_json::from_slice(&std::fs::read(file)?)?;
                if server.stands() == Stands::Serves {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub fn started_by(app: Process, state_dir: &Path) -> anyhow::Result<Option<SessionServer>> {
        kept_for(app, state_dir).read()
    }

    pub fn stands(&self) -> Stands {
        if self.process.still_runs() {
            Stands::Serves
        } else if self.ended_for_a_newer_build {
            Stands::EndedForANewerBuild
        } else {
            Stands::Ended
        }
    }
}

fn kept_for(app: Process, state_dir: &Path) -> KeptForSession {
    KeptForSession::in_folder(state_dir, DIR, &format!("{}-{}", app.pid, app.started))
}

pub fn serves(state_dir: &Path, served_as: ServedAs, now: Timestamp) {
    note(state_dir, now, |process, _| {
        Some(SessionServer {
            process,
            ended_for_a_newer_build: false,
            served_as: Some(served_as),
        })
    });
}

pub fn ends_for_a_newer_build(state_dir: &Path, now: Timestamp) {
    note(state_dir, now, |process, noted| {
        noted
            .filter(|noted| noted.process == process)
            .map(|noted| SessionServer {
                ended_for_a_newer_build: true,
                ..noted
            })
    });
}

fn note(
    state_dir: &Path,
    now: Timestamp,
    becomes: impl FnOnce(Process, Option<SessionServer>) -> Option<SessionServer>,
) {
    let Some((app, own)) = Process::parent().zip(Process::running(std::process::id())) else {
        return;
    };
    let kept = kept_for(app, state_dir);
    let noted =
        kept.lock().and_then(
            |_locked| match becomes(own, kept.read().unwrap_or_default()) {
                Some(server) => kept.write(&server, now),
                None => Ok(()),
            },
        );
    if let Err(error) = noted {
        tracing::warn!(name: "mcp.server_not_noted", error = format!("{error:#}"), "mcp.server_not_noted");
    }
}
