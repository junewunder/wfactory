#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod job;
pub mod task;

use std::fmt::{Debug, Display};

use strum::IntoEnumIterator;

pub trait Machine: Copy + Eq + Debug + Display + IntoEnumIterator + 'static {
    type Event: Copy + Eq + Debug + Display + IntoEnumIterator + 'static;
    const NAME: &'static str;
    const INITIAL: Self;
    const TABLE: &'static [(Self, Self::Event, Self)];

    fn on(self, event: Self::Event) -> Option<Self> {
        Self::TABLE
            .iter()
            .find(|(from, on, _)| *from == self && *on == event)
            .map(|(_, _, to)| *to)
    }

    fn is_final(self) -> bool {
        Self::TABLE.iter().all(|(from, _, _)| *from != self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Illegal {
    pub machine: &'static str,
    pub state: String,
    pub event: String,
}

impl Display for Illegal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: cannot {} while {}",
            self.machine, self.event, self.state
        )
    }
}

impl std::error::Error for Illegal {}

pub fn step<M: Machine>(state: M, event: M::Event) -> Result<M, Illegal> {
    state.on(event).ok_or_else(|| Illegal {
        machine: M::NAME,
        state: state.to_string(),
        event: event.to_string(),
    })
}

pub fn mermaid<M: Machine>() -> String {
    let mut lines = vec![
        String::from("stateDiagram-v2"),
        format!("    [*] --> {}", M::INITIAL),
    ];
    for (from, event, to) in M::TABLE {
        lines.push(format!("    {from} --> {to}: {event}"));
    }
    for state in M::iter() {
        if state.is_final() {
            lines.push(format!("    {state} --> [*]"));
        }
    }
    let mut diagram = lines.join("\n");
    diagram.push('\n');
    diagram
}

pub fn diagrams() -> Vec<(&'static str, String)> {
    vec![
        (task::State::NAME, mermaid::<task::State>()),
        (job::State::NAME, mermaid::<job::State>()),
    ]
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::str::FromStr;

    use super::{Illegal, Machine, diagrams, job, mermaid, step, task};

    fn assert_the_table_is_sound<M: Machine + FromStr>() {
        let mut pairs = BTreeSet::new();
        for (from, event, _) in M::TABLE {
            assert!(
                pairs.insert((from.to_string(), event.to_string())),
                "{}: two rows for {from} on {event}",
                M::NAME
            );
        }
        let mut reached = vec![M::INITIAL];
        let mut next = 0;
        while let Some(state) = reached.get(next).copied() {
            for (from, _, to) in M::TABLE {
                if *from == state && !reached.contains(to) {
                    reached.push(*to);
                }
            }
            next += 1;
        }
        for state in M::iter() {
            assert!(
                reached.contains(&state),
                "{}: {state} cannot be reached from {}",
                M::NAME,
                M::INITIAL
            );
        }
        let initial = M::INITIAL.to_string();
        assert!(
            M::from_str(&initial).ok() == Some(M::INITIAL),
            "{}: {initial} does not parse back",
            M::NAME
        );
    }

    #[test]
    fn every_machine_has_one_row_per_pair_and_reaches_every_state() {
        assert_the_table_is_sound::<task::State>();
        assert_the_table_is_sound::<job::State>();
    }

    #[test]
    fn a_pair_with_no_row_is_illegal() {
        assert_eq!(task::State::Done.on(task::Event::Claim), None);
        assert_eq!(
            task::State::Queued.on(task::Event::Claim),
            Some(task::State::Claimed)
        );
    }

    #[test]
    fn illegal_names_the_machine_the_event_and_the_state() {
        let illegal = Illegal {
            machine: "task",
            state: String::from("done"),
            event: String::from("claim"),
        };
        assert_eq!(illegal.to_string(), "task: cannot claim while done");
    }

    #[test]
    fn step_refuses_an_illegal_pair_with_snake_case_names() {
        let refused = step(task::State::Done, task::Event::Claim).unwrap_err();
        assert_eq!(refused.to_string(), "task: cannot claim while done");
    }

    #[test]
    fn the_task_diagram_starts_at_queued_and_ends_at_the_terminal_states() {
        let diagram = mermaid::<task::State>();
        let lines: Vec<&str> = diagram.lines().collect();
        assert_eq!(lines[0], "stateDiagram-v2");
        assert_eq!(lines[1], "    [*] --> queued");
        assert!(lines.contains(&"    claimed --> stuck: escalate"));
        assert!(lines.contains(&"    done --> [*]"));
        assert!(lines.contains(&"    dropped --> [*]"));
        assert!(!lines.contains(&"    stuck --> [*]"));
    }

    #[test]
    fn a_state_with_no_way_out_is_final() {
        assert!(job::State::Exited.is_final());
        assert!(job::State::Lost.is_final());
        assert!(!job::State::Stopping.is_final());
        assert!(task::State::Done.is_final());
        assert!(!task::State::Stuck.is_final());
    }

    #[test]
    fn diagrams_lists_every_machine_by_name() {
        let names: Vec<&str> = diagrams().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, vec![task::State::NAME, job::State::NAME]);
    }
}
