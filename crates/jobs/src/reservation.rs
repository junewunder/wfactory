use jiff::{SignedDuration, Timestamp};
use machines::reservation::{Event, State};
use machines::{Machine, step};
use os::{Admission, JobName, JobSpec, Promised, Reserved, Unreachable};

pub const RESERVATION_ENDED_EVENT: &str = "job.reservation_ended";

pub(crate) struct Reservation {
    name: JobName,
    state: State,
    kept: Option<os::Reservation>,
}

impl Reservation {
    pub(crate) fn under(admission: &Admission, spec: &JobSpec) -> Result<Reservation, Unreachable> {
        Ok(Reservation {
            name: spec.name.clone(),
            state: State::INITIAL,
            kept: Some(admission.reserve(spec)?),
        })
    }

    pub(crate) fn loaded(mut self) {
        self.end(Event::Loaded);
    }

    fn end(&mut self, event: Event) {
        if let Some(to) = ended(&self.name, self.state, event) {
            self.state = to;
            self.kept = None;
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.end(Event::LaunchFailed);
    }
}

fn ended(name: &JobName, from: State, event: Event) -> Option<State> {
    let to = step(from, event).ok()?;
    macro_rules! log {
        ($level:expr) => {
            tracing::event!(
                name: "job.reservation_ended",
                $level,
                machine = State::NAME,
                name = name.as_str(),
                %from,
                %event,
                %to,
                "job.reservation_ended"
            )
        };
    }
    match event {
        Event::Loaded => log!(tracing::Level::DEBUG),
        Event::LaunchFailed | Event::LauncherGone => log!(tracing::Level::WARN),
    }
    Some(to)
}

pub(crate) struct Counted {
    pub running: Vec<Promised>,
    pub not_started: Vec<Promised>,
}

impl Counted {
    pub(crate) fn of(
        mut running: Vec<Promised>,
        reserved: Vec<Reserved>,
        admission: Option<&Admission>,
        launch_timeout: SignedDuration,
        now: Timestamp,
    ) -> Counted {
        let mut not_started = Vec::new();
        for reservation in reserved {
            let name = &reservation.promised.name;
            let service = running.iter().find(|service| service.name == *name);
            let seen = service.is_some();
            let measured = service.is_some_and(|service| {
                service.memory_needed.is_none() || service.held.known().is_some()
            });
            let given_up = now.duration_since(reservation.at) > launch_timeout;
            if reservation.launcher_gone && (measured || given_up) {
                let event = if seen {
                    Event::Loaded
                } else {
                    Event::LauncherGone
                };
                if let Some(admission) = admission {
                    clear(admission, name, event);
                }
            } else if !measured {
                running.retain(|service| service.name != *name);
                not_started.push(reservation.promised);
            }
        }
        let (running, queued) = running.into_iter().partition(|service| service.started);
        not_started.extend::<Vec<Promised>>(queued);
        Counted {
            running,
            not_started,
        }
    }

    pub(crate) fn all(&self) -> impl Iterator<Item = &Promised> {
        self.running.iter().chain(&self.not_started)
    }
}

fn clear(admission: &Admission, name: &JobName, event: Event) {
    match admission.clear(name) {
        Ok(()) => {
            ended(name, State::Reserved, event);
        }
        Err(error) => tracing::warn!(
            name: "job.reservation_not_cleared",
            machine = State::NAME,
            name = name.as_str(),
            why = error.why,
            "job.reservation_not_cleared"
        ),
    }
}
