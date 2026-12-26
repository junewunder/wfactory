use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use lane::SessionIds;
use os::Process;
use serde::{Deserialize, Serialize};
use store::Store;
use tracker::{
    Identity, OpenedSession, OpenedSessionId, OpenedSessions, Reached, ReachedBy,
    SEEN_WRITTEN_EVERY, ServerWas,
};

use crate::hook::{App, Event, Moment, is_of_a_session_wf_started};

const MARKS_DIR: &str = "opened-sessions";
const LOOKS_AGAIN_AFTER: Duration = Duration::from_millis(200);
pub const WAITS_FOR_THE_STORE: Duration = Duration::from_millis(300);

static ONE_THREAD_RECORDS_AT_A_TIME: Mutex<()> = Mutex::new(());

pub fn in_turn_with_this_hooks_other_threads<T>(record: impl FnOnce() -> T) -> T {
    let _turn = ONE_THREAD_RECORDS_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    record()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub id: OpenedSessionId,
    reached_by: ReachedBy,
    written_at: Timestamp,
}

impl Mark {
    fn path(state_dir: &Path, app: impl Display, session: &str) -> PathBuf {
        state_dir.join(MARKS_DIR).join(file_name(app, session))
    }

    fn write(&self, path: &Path) -> std::io::Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&file, self)?;
        file.persist(path)?;
        Ok(())
    }
}

pub fn file_name(app: impl Display, session: &str) -> String {
    let named: String = session
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' => char::from(byte).into(),
            other => format!("%{other:02x}"),
        })
        .collect();
    format!("{app}.{named}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    app: App,
    session: String,
    thread: Option<String>,
    checkout: PathBuf,
    process: Option<Process>,
    parent: Option<String>,
    launched_by: Vec<String>,
    by: ReachedBy,
}

pub struct Recording {
    recorded: mpsc::Receiver<Option<OpenedSessionId>>,
    began: Instant,
}

impl Recording {
    pub fn within(self, limit: Duration) -> Option<OpenedSessionId> {
        let left = limit.saturating_sub(self.began.elapsed());
        self.recorded.recv_timeout(left).unwrap_or_else(|error| {
            tracing::info!(name: "opened_session.not_recorded", %error, "opened_session.not_recorded");
            None
        })
    }
}

impl Opened {
    pub fn by_a_hook(event: &Event) -> Option<Opened> {
        if is_of_a_session_wf_started() || event.session.is_empty() {
            return None;
        }
        Some(Opened {
            app: event.app,
            session: event.session.clone(),
            thread: SessionIds::of(|name| std::env::var(name).ok()).thread,
            checkout: event.folder.clone(),
            process: event.app.session_process(),
            parent: None,
            launched_by: lane::launched_by(|name| std::env::var(name).ok()),
            by: ReachedBy::Hooks,
        })
    }

    pub fn by_a_server(ids: &SessionIds, checkout: &Path) -> Option<Opened> {
        Some(Opened {
            app: App::ClaudeCode,
            session: ids.session.clone()?,
            thread: ids.thread.clone(),
            checkout: checkout.to_path_buf(),
            process: Process::parent(),
            parent: None,
            launched_by: lane::launched_by(|name| std::env::var(name).ok()),
            by: ReachedBy::Tools,
        })
    }

    pub fn parent_of_a_server(
        &mut self,
        store: &Store,
        an_ending_one_has: Duration,
    ) -> anyhow::Result<Option<String>> {
        self.find_its_parent(store)?;
        let app = self.app.to_string();
        let began = os::call_began();
        while self.parent.is_none() {
            let other = tracker::other_session_running_in_its_thread(
                store.sql()?,
                &self.reached(&app),
                Process::still_runs,
            )?;
            if other.is_none() || began.elapsed() >= an_ending_one_has {
                self.parent = other;
                break;
            }
            std::thread::sleep(LOOKS_AGAIN_AFTER);
        }
        Ok(self.parent.clone())
    }

    pub fn parent_of_an_unrecorded_server(
        store: &Store,
        session: Option<&str>,
        thread: Option<&str>,
    ) -> anyhow::Result<Option<String>> {
        let process = Process::parent();
        let of = Identity {
            session,
            thread,
            process,
        };
        Ok(tracker::session_that_started(
            store.sql()?,
            &of,
            &above(process),
            &[],
        )?)
    }

    fn find_its_parent(&mut self, store: &Store) -> anyhow::Result<()> {
        self.parent = tracker::session_that_started(
            store.sql()?,
            &self.reached(&self.app.to_string()).identity(),
            &above(self.process),
            &self.launched_by,
        )?;
        Ok(())
    }

    pub fn names(&self) -> (App, &str, Option<Process>) {
        (self.app, &self.session, self.process)
    }

    fn mark_path(&self, state_dir: &Path) -> PathBuf {
        Mark::path(state_dir, self.app, &self.session)
    }

    pub fn fresh_mark(&self, state_dir: &Path, now: Timestamp) -> Option<Mark> {
        let read = std::fs::read(self.mark_path(state_dir)).ok()?;
        let mark: Mark = serde_json::from_slice(&read).ok()?;
        let age = now.duration_since(mark.written_at);
        let fresh = age >= SignedDuration::ZERO && age < SEEN_WRITTEN_EVERY;
        (fresh && mark.reached_by.includes(self.by)).then_some(mark)
    }

    pub fn record_beside(
        mut self,
        event: &Arc<Event>,
        checkout: Option<PathBuf>,
        state_dir: &Path,
        now: Timestamp,
    ) -> Option<Recording> {
        if let Some(top) = checkout {
            self.checkout = top;
        }
        let (sender, recorded) = mpsc::channel();
        let began = os::call_began();
        let event = Arc::clone(event);
        let state_dir = state_dir.to_path_buf();
        let span = tracing::Span::current();
        let started = std::thread::Builder::new()
            .name(String::from("opened session"))
            .spawn(move || {
                let _entered = span.enter();
                let recorded = in_turn_with_this_hooks_other_threads(|| {
                    os::busy_for_at_most(WAITS_FOR_THE_STORE, || {
                        self.record_a_hook(&event.moment, &state_dir, now)
                    })
                });
                let _ = sender.send(self.or_logged(recorded));
            });
        match started {
            Ok(_) => Some(Recording { recorded, began }),
            Err(error) => {
                tracing::info!(name: "opened_session.not_recorded", %error, "opened_session.not_recorded");
                None
            }
        }
    }

    pub fn recorded_in(
        mut self,
        store: &mut Store,
        checkout: Option<&Path>,
        now: Timestamp,
    ) -> anyhow::Result<OpenedSessionId> {
        if let Some(top) = checkout {
            self.checkout = top.to_path_buf();
        }
        self.find_its_parent(store)?;
        let session = self.reaches(|reached| OpenedSessions::new(store).hook_ran(reached, now))?;
        Ok(session.id)
    }

    fn record_a_hook(
        &mut self,
        moment: &Moment,
        state_dir: &Path,
        now: Timestamp,
    ) -> anyhow::Result<Option<OpenedSessionId>> {
        let mut store = crate::commands::open_store(state_dir, now)?.reporting_moves();
        if *moment == Moment::SessionEnds {
            self.ended(state_dir, |app, session| {
                OpenedSessions::new(&mut store).end(app, session, now)
            })?;
            return Ok(None);
        }
        self.find_its_parent(&store)?;
        let session =
            self.reaches(|reached| OpenedSessions::new(&mut store).hook_ran(reached, now))?;
        self.seen(&mut store, state_dir, &session, now);
        Ok(Some(session.id))
    }

    pub fn server_was(
        &mut self,
        was: ServerWas,
        store: &mut Store,
        state_dir: &Path,
        now: Timestamp,
    ) -> Option<OpenedSessionId> {
        let recorded = os::busy_for_at_most(WAITS_FOR_THE_STORE, || {
            let found =
                self.reaches(|reached| OpenedSessions::new(store).server_was(was, reached, now))?;
            let Some(session) = found else {
                return Ok(None);
            };
            self.session.clone_from(&session.session);
            self.seen(store, state_dir, &session, now);
            Ok(Some(session.id))
        });
        self.or_logged(recorded)
    }

    pub fn server_left(&self, store: &mut Store, state_dir: &Path, now: Timestamp) {
        let recorded = os::busy_for_at_most(WAITS_FOR_THE_STORE, || {
            self.ended(state_dir, |app, session| {
                OpenedSessions::new(store).server_left(app, session, now)
            })
        });
        self.or_logged(recorded.map(|()| None));
    }

    fn reaches<T>(
        &self,
        record: impl FnOnce(&Reached<'_>) -> Result<T, tracker::Error>,
    ) -> anyhow::Result<T> {
        Ok(record(&self.reached(&self.app.to_string()))?)
    }

    fn reached<'a>(&'a self, app: &'a str) -> Reached<'a> {
        Reached {
            app,
            session: &self.session,
            thread: self.thread.as_deref(),
            checkout: &self.checkout,
            process: self.process,
            parent: self.parent.as_deref(),
            by: self.by,
        }
    }

    fn ended(
        &self,
        state_dir: &Path,
        end: impl FnOnce(&str, &str) -> Result<(), tracker::Error>,
    ) -> anyhow::Result<()> {
        forget(&self.mark_path(state_dir));
        Ok(end(&self.app.to_string(), &self.session)?)
    }

    fn seen(&self, store: &mut Store, state_dir: &Path, session: &OpenedSession, now: Timestamp) {
        let path = self.mark_path(state_dir);
        let mark = Mark {
            id: session.id,
            reached_by: session.reached_by,
            written_at: now,
        };
        if let Err(error) = mark.write(&path) {
            tracing::info!(name: "opened_session.not_marked", path = %path.display(), error = %error, "opened_session.not_marked");
        }
        match OpenedSessions::new(store).give_up_the_gone(Process::still_runs, now) {
            Ok(gone) => gone
                .iter()
                .for_each(|gone| forget(&Mark::path(state_dir, &gone.app, &gone.session))),
            Err(error) => {
                tracing::info!(name: "opened_session.gone_not_given_up", error = %error, "opened_session.gone_not_given_up");
            }
        }
    }

    fn or_logged(
        &self,
        recorded: anyhow::Result<Option<OpenedSessionId>>,
    ) -> Option<OpenedSessionId> {
        recorded.unwrap_or_else(|error| {
            tracing::info!(
                name: "opened_session.not_recorded",
                app = %self.app,
                session = self.session,
                reached_by = %self.by,
                state_not_opened = refuses_this_build(&error),
                error = format!("{error:#}"),
                "opened_session.not_recorded"
            );
            None
        })
    }
}

fn refuses_this_build(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<store::Error>(),
        Some(store::Error::SchemaTooNew { .. } | store::Error::RunOnAnotherBuild { .. })
    )
}

fn above(process: Option<Process>) -> Vec<Process> {
    process
        .map(|process| process.ancestors())
        .unwrap_or_default()
}

fn forget(mark: &Path) {
    if let Err(error) = std::fs::remove_file(mark)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::info!(name: "opened_session.mark_not_removed", path = %mark.display(), error = %error, "opened_session.mark_not_removed");
    }
}
