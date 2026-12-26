use std::os::fd::IntoRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;
use lane::{CallsWanted, Clock, Handover, OwnerScope};
use os::Os;
use serde::{Deserialize, Serialize};
use store::Store;

use crate::SystemClock;
use crate::commands::open_store;
use crate::mcp::OwnerSession;
use crate::opened::Opened;
use crate::room_waits::RoomWaits;
use crate::session_input::{Closed, SessionInput};

pub const COPY_CALLS: &str = "copy-calls";
const A_CALL_MAY_STILL_ANSWER_FOR: Duration = Duration::from_millis(80);
const SESSION_ENDED: &str = "the session that asked for it has ended";
const THIS_BUILD_ALSO_ONCE_REPLACED: &str = "/proc/self/exe";
const NOT_REACHED_BY_SIGNALS_TO_THE_SERVERS_GROUP: i32 = 0;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallsLeft {
    pub owner_session: String,
    pub checkout: PathBuf,
    pub parent: Option<String>,
    pub codex_thread: Option<String>,
    pub no_session_lock: Option<String>,
    pub ran: CallsWanted,
    pub server_ended: bool,
}

impl CallsLeft {
    fn copied_by_a_process_of_its_own(&self, state_dir: &Path) -> anyhow::Result<Child> {
        let itself = Path::new(THIS_BUILD_ALSO_ONCE_REPLACED);
        let program = match itself.exists() {
            true => itself.to_path_buf(),
            false => os::executable()?,
        };
        Command::new(program)
            .arg("--quiet")
            .arg("--state-dir")
            .arg(std::path::absolute(state_dir)?)
            .arg(COPY_CALLS)
            .arg(serde_json::to_string(self)?)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(NOT_REACHED_BY_SIGNALS_TO_THE_SERVERS_GROUP)
            .spawn()
            .context("cannot start the process that copies the session's calls")
    }

    fn copied_once_this_process_is_gone(&self, state_dir: &Path) -> anyhow::Result<()> {
        let copying = self.copied_by_a_process_of_its_own(state_dir)?;
        let _closed_as_this_process_ends = copying.stdin.map(IntoRawFd::into_raw_fd);
        Ok(())
    }

    pub fn copy(&self, state_dir: &Path) {
        lane::OwnersServer {
            state_dir,
            owner_session: &self.owner_session,
            ids: &lane::SessionIds {
                parent: self.parent.clone(),
                codex_thread: self.codex_thread.clone(),
                ..lane::SessionIds::of(|name| std::env::var(name).ok())
            },
            session_lock: self.no_session_lock.as_deref().map_or(Ok(()), Err),
            checkout: &self.checkout,
            ran: self.ran.clone(),
        }
        .log_its_end();
    }
}

pub struct EndsAs {
    scope: OwnerScope,
    parent: Option<String>,
    codex_thread: Option<String>,
    no_session_lock: Option<String>,
}

impl EndsAs {
    pub fn of(owner: &OwnerSession) -> EndsAs {
        EndsAs {
            scope: owner.scope.clone(),
            parent: owner.ids.parent.clone(),
            codex_thread: owner.ids.codex_thread.clone(),
            no_session_lock: match &owner.session_lock {
                Some(Err(why)) => Some(why.clone()),
                Some(Ok(_)) | None => None,
            },
        }
    }
}

pub struct SessionEnd {
    pub state_dir: PathBuf,
    pub ends_as: EndsAs,
    pub opened: Option<Opened>,
    pub handover: Option<Arc<Handover>>,
    pub serves_from: Timestamp,
    pub room_waits: Option<RoomWaits>,
    pub script_runs: os::RunsWithInput,
}

impl SessionEnd {
    fn calls_left(&mut self, to: Timestamp, server_ended: bool) -> CallsLeft {
        let from = std::mem::replace(&mut self.serves_from, to);
        CallsLeft {
            owner_session: self.ends_as.scope.server.clone(),
            checkout: self.ends_as.scope.checkout.clone(),
            parent: self.ends_as.parent.clone(),
            codex_thread: self.ends_as.codex_thread.clone(),
            no_session_lock: self.ends_as.no_session_lock.clone(),
            ran: CallsWanted {
                left_to_units: self
                    .handover
                    .as_ref()
                    .map(|handover| handover.units_spans.so_far())
                    .unwrap_or_default(),
                ..CallsWanted::between(from, to)
            },
            server_ended,
        }
    }

    fn close(
        mut self,
        store: anyhow::Result<&mut Store>,
        os: anyhow::Result<&dyn Os>,
        closed: Closed,
    ) -> anyhow::Result<()> {
        let ended_at = SystemClock.now();
        if let Some(waits) = &self.room_waits {
            waits.end(SESSION_ENDED);
        }
        self.script_runs.end_all_and_start_no_more();
        let (stopped, store) = match store {
            Ok(store) => (
                os.and_then(|os| {
                    let scope = &self.ends_as.scope;
                    Ok(scope.stop_started_in(store, os, &SystemClock)?)
                }),
                Some(store),
            ),
            Err(error) => (Err(error), None),
        };
        tracing::info!(
            name: "mcp.owner_session_ended",
            owner_session = self.ends_as.scope.server,
            signal = closed.signal(),
            jobs_asked_to_stop = stopped.as_ref().ok().map(Vec::len),
            jobs_not_stopped = stopped.as_ref().err().map(|error| format!("{error:#}")),
            "mcp.owner_session_ended"
        );
        let left = self.calls_left(ended_at, true);
        if let Err(error) = left.copied_once_this_process_is_gone(&self.state_dir) {
            not_copied(&left, &error);
        }
        if let (Some(opened), Some(store)) = (&self.opened, store) {
            opened.server_left(store, &self.state_dir, SystemClock.now());
        }
        stopped.map(|_| ())
    }
}

pub fn wait_until_the_server_is_gone() -> std::io::Result<()> {
    std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink()).map(|_| ())
}

fn not_copied(left: &CallsLeft, error: &anyhow::Error) {
    tracing::warn!(
        name: "owner_session.calls_not_copied",
        owner_session = left.owner_session,
        why = format!("{error:#}"),
        "owner_session.calls_not_copied"
    );
}

impl Closed {
    pub fn signal(self) -> Option<i32> {
        match self {
            Closed::InputEnded => None,
            Closed::Signal(signal) => Some(signal),
        }
    }

    fn code(self) -> u8 {
        self.signal()
            .map_or(0, |signal| u8::try_from(128 + signal).unwrap_or(u8::MAX))
    }

    pub fn exit_code(self) -> ExitCode {
        ExitCode::from(self.code())
    }
}

#[derive(Clone)]
pub struct EndsOnce(Arc<Mutex<Option<SessionEnd>>>);

impl EndsOnce {
    pub fn new(end: SessionEnd) -> EndsOnce {
        EndsOnce(Arc::new(Mutex::new(Some(end))))
    }

    fn lock(&self) -> MutexGuard<'_, Option<SessionEnd>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn hold(&self) -> MutexGuard<'_, Option<SessionEnd>> {
        loop {
            let held = self.lock();
            if held.is_some() {
                return held;
            }
            drop(held);
            std::thread::park();
        }
    }

    pub fn now_end_as(&self, ends_as: EndsAs) {
        if let Some(end) = self.hold().as_mut() {
            end.ends_as = ends_as;
        }
    }

    pub fn close(&self, store: &mut Store, os: &dyn Os, closed: Closed) -> anyhow::Result<()> {
        let end = self.hold().take();
        end.map_or(Ok(()), |end| end.close(Ok(store), Ok(os), closed))
    }

    pub fn copy_calls_until(&self, to: Timestamp) {
        let left = self
            .hold()
            .as_mut()
            .map(|end| (end.calls_left(to, false), end.state_dir.clone()));
        let Some((left, state_dir)) = left else {
            return;
        };
        let copied = left
            .copied_by_a_process_of_its_own(&state_dir)
            .and_then(|mut copying| Ok(copying.wait()?));
        if let Err(error) = copied {
            not_copied(&left, &error);
        }
    }

    pub fn close_when_a_call_outlasts(&self, input: Arc<SessionInput>, span: tracing::Span) {
        let ends = self.clone();
        std::thread::spawn(move || {
            let closed = input.wait_until_a_call_outlasts_the_close(A_CALL_MAY_STILL_ANSWER_FOR);
            let Some(end) = ends.lock().take() else {
                return;
            };
            span.in_scope(|| {
                let mut store =
                    open_store(&end.state_dir, SystemClock.now()).map(Store::reporting_moves);
                let store = store.as_mut().map_err(|error| anyhow::anyhow!("{error:#}"));
                let os = jobs::job_runner();
                let os = match &os {
                    Ok(os) => Ok(&**os as &dyn Os),
                    Err(error) => Err(anyhow::anyhow!("{error}")),
                };
                let _ = end.close(store, os, closed);
            });
            crate::logging::flush_the_log();
            std::process::exit(i32::from(closed.code()));
        });
    }
}
