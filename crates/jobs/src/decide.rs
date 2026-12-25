use jiff::SignedDuration;
use machines::job::{Event, State};
use os::{End, How, Observed};

use crate::Policy;

pub fn next_event(
    state: State,
    observed: &Observed,
    since_launch: SignedDuration,
    policy: &Policy,
) -> Option<Event> {
    let ended = |end: &End| match end.how {
        How::OutOfMemory => Event::Oom,
        _ if end.timed_out => Event::PastItsLimit,
        How::Exited { .. } | How::Signaled { .. } => Event::Exited,
    };
    match (state, observed) {
        (State::Launching | State::Running | State::Stopping, Observed::Unknown { .. }) => {
            Some(Event::Unknown)
        }
        (State::Launching, Observed::Absent | Observed::NotStarted | Observed::Starting) => {
            (since_launch > policy.launch_timeout).then_some(Event::LaunchTimedOut)
        }
        (State::Launching, Observed::Running { .. } | Observed::Lost { .. }) => {
            Some(Event::Started)
        }
        (State::Launching | State::Running, Observed::Ended(end)) => Some(ended(end)),
        (
            State::Running | State::Stopping,
            Observed::Running { .. } | Observed::NotStarted | Observed::Starting,
        ) => None,
        (State::Running, Observed::Absent | Observed::Lost { .. }) => Some(Event::Vanished),
        (State::Stopping, Observed::Absent | Observed::Ended(_) | Observed::Lost { .. }) => {
            Some(Event::Gone)
        }
        (State::Exited | State::Stopped | State::Killed | State::Lost, _) => None,
    }
}

pub fn seen(observed: &Observed) -> String {
    match observed {
        Observed::Unknown { why } | Observed::Lost { why } => why.clone(),
        Observed::Absent => String::from("not found"),
        Observed::NotStarted => String::from("loaded and not started yet"),
        Observed::Starting => String::from("starting"),
        Observed::Running { pid, .. } => format!("running as pid {pid}"),
        Observed::Ended(end) => match end.how {
            How::Exited { code } => format!("exit code {code}"),
            How::Signaled { signal } => format!("signal {signal}"),
            How::OutOfMemory => String::from("out of memory"),
        },
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;
    use machines::Machine;
    use machines::job::{Event, State};
    use os::{End, How, Observed};
    use strum::IntoEnumIterator;

    use super::next_event;
    use crate::Policy;

    fn end(how: How) -> End {
        End {
            how,
            ended_at: None,
            memory_peak: None,
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        }
    }

    fn ended(how: How) -> Observed {
        Observed::Ended(end(how))
    }

    fn observations() -> Vec<(&'static str, Observed)> {
        vec![
            (
                "unknown",
                Observed::Unknown {
                    why: String::from("timed out"),
                },
            ),
            ("absent", Observed::Absent),
            (
                "lost",
                Observed::Lost {
                    why: String::from("nobody saw it end"),
                },
            ),
            ("not_started", Observed::NotStarted),
            ("starting", Observed::Starting),
            (
                "running",
                Observed::Running {
                    pid: 7,
                    memory_in_use: None,
                },
            ),
            ("exited", ended(How::Exited { code: 0 })),
            ("failed", ended(How::Exited { code: 3 })),
            ("signaled", ended(How::Signaled { signal: 9 })),
            ("oom", ended(How::OutOfMemory)),
            (
                "past_limit",
                Observed::Ended(End {
                    timed_out: true,
                    ..end(How::Signaled { signal: 15 })
                }),
            ),
        ]
    }

    fn expected(state: State, seen: &str, timed_out: bool) -> Option<Event> {
        use Event as E;
        use State as S;
        match (state, seen) {
            (S::Launching | S::Running | S::Stopping, "unknown") => Some(E::Unknown),
            (S::Launching, "absent" | "not_started" | "starting") if timed_out => {
                Some(E::LaunchTimedOut)
            }
            (S::Launching, "absent" | "not_started" | "starting") => None,
            (S::Launching, "running" | "lost") => Some(E::Started),
            (S::Launching | S::Running, "oom") => Some(E::Oom),
            (S::Launching | S::Running, "past_limit") => Some(E::PastItsLimit),
            (S::Launching | S::Running, "exited" | "failed" | "signaled") => Some(E::Exited),
            (S::Running | S::Stopping, "running" | "not_started" | "starting") => None,
            (S::Running, "absent" | "lost") => Some(E::Vanished),
            (
                S::Stopping,
                "absent" | "lost" | "exited" | "failed" | "signaled" | "oom" | "past_limit",
            ) => Some(E::Gone),
            _ => None,
        }
    }

    #[test]
    fn every_state_and_observation_picks_the_tables_event() {
        let policy = Policy::default();
        let inside = SignedDuration::from_secs(30);
        let past = SignedDuration::from_secs(31);
        for state in State::iter() {
            for (seen, observed) in observations() {
                for (since, timed_out) in [(inside, false), (past, true)] {
                    let event = next_event(state, &observed, since, &policy);
                    assert_eq!(
                        event,
                        expected(state, seen, timed_out),
                        "{state} seeing {seen} after {since:#}"
                    );
                    if let Some(event) = event {
                        assert!(
                            state.on(event).is_some(),
                            "{state} seeing {seen} picks {event}, which the machine refuses"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_launching_job_seen_absent_inside_the_timeout_is_left_alone() {
        let policy = Policy::default();
        assert_eq!(
            next_event(
                State::Launching,
                &Observed::Absent,
                SignedDuration::from_secs(30),
                &policy
            ),
            None
        );
        assert_ne!(
            next_event(
                State::Launching,
                &Observed::Absent,
                SignedDuration::from_hours(1),
                &policy
            ),
            Some(Event::Vanished)
        );
    }

    #[test]
    fn the_launch_timeout_is_the_policys() {
        let policy = Policy {
            launch_timeout: SignedDuration::from_secs(5),
            ..Policy::default()
        };
        assert_eq!(
            next_event(
                State::Launching,
                &Observed::Starting,
                SignedDuration::from_secs(6),
                &policy
            ),
            Some(Event::LaunchTimedOut)
        );
        assert_eq!(
            Policy::default().launch_timeout,
            SignedDuration::from_secs(30)
        );
    }
}
