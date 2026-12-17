#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod draft_close;
pub mod entry;
pub mod github;
pub mod job;
pub mod landing;
pub mod overseer;
pub mod room_wait;
pub mod unit;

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
        (unit::State::NAME, mermaid::<unit::State>()),
        (job::State::NAME, mermaid::<job::State>()),
        (entry::State::NAME, mermaid::<entry::State>()),
        (landing::State::NAME, mermaid::<landing::State>()),
        (overseer::State::NAME, mermaid::<overseer::State>()),
        (room_wait::State::NAME, mermaid::<room_wait::State>()),
        (github::State::NAME, mermaid::<github::State>()),
        (draft_close::State::NAME, mermaid::<draft_close::State>()),
    ]
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::str::FromStr;

    use super::{
        Illegal, Machine, diagrams, draft_close, entry, github, job, landing, mermaid, overseer,
        room_wait, step, unit,
    };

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
        assert_the_table_is_sound::<unit::State>();
        assert_the_table_is_sound::<job::State>();
        assert_the_table_is_sound::<entry::State>();
        assert_the_table_is_sound::<landing::State>();
        assert_the_table_is_sound::<overseer::State>();
        assert_the_table_is_sound::<room_wait::State>();
        assert_the_table_is_sound::<github::State>();
        assert_the_table_is_sound::<draft_close::State>();
    }

    #[test]
    fn a_pair_with_no_row_is_illegal() {
        assert_eq!(unit::State::Done.on(unit::Event::Claim), None);
        assert_eq!(
            unit::State::Queued.on(unit::Event::Claim),
            Some(unit::State::Claimed)
        );
    }

    #[test]
    fn illegal_names_the_machine_the_event_and_the_state() {
        let illegal = Illegal {
            machine: "unit",
            state: String::from("done"),
            event: String::from("claim"),
        };
        assert_eq!(illegal.to_string(), "unit: cannot claim while done");
    }

    #[test]
    fn step_refuses_an_illegal_pair_with_snake_case_names() {
        let refused = step(unit::State::Done, unit::Event::Claim).unwrap_err();
        assert_eq!(refused.to_string(), "unit: cannot claim while done");
    }

    #[test]
    fn the_unit_diagram_starts_at_queued_and_ends_at_the_terminal_states() {
        let diagram = mermaid::<unit::State>();
        let lines: Vec<&str> = diagram.lines().collect();
        assert_eq!(lines[0], "stateDiagram-v2");
        assert_eq!(lines[1], "    [*] --> queued");
        assert!(lines.contains(&"    claimed --> stuck: escalate"));
        assert!(lines.contains(&"    done --> [*]"));
        assert!(lines.contains(&"    dropped --> [*]"));
        assert!(!lines.contains(&"    stuck --> [*]"));
    }

    #[test]
    fn the_entry_diagram_is_the_one_the_design_settled() {
        assert_eq!(
            mermaid::<entry::State>(),
            "stateDiagram-v2\n    [*] --> absent\n    absent --> building: claim\n    building --> published: publish\n    building --> absent: fail\n    building --> absent: builder_lost\n    published --> absent: prune\n"
        );
    }

    #[test]
    fn a_state_with_no_way_out_is_final() {
        assert!(job::State::Exited.is_final());
        assert!(job::State::Lost.is_final());
        assert!(!job::State::Stopping.is_final());
        assert!(unit::State::Done.is_final());
        assert!(!unit::State::Stuck.is_final());
    }

    #[test]
    fn diagrams_lists_every_machine_by_name() {
        let names: Vec<&str> = diagrams().into_iter().map(|(name, _)| name).collect();
        assert_eq!(
            names,
            vec![
                unit::State::NAME,
                job::State::NAME,
                entry::State::NAME,
                landing::State::NAME,
                overseer::State::NAME,
                room_wait::State::NAME,
                github::State::NAME,
                draft_close::State::NAME
            ]
        );
    }
}
