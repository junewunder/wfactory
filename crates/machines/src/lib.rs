#![deny(clippy::print_stdout, clippy::print_stderr)]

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

macro_rules! machines {
    ($(pub mod $machine:ident;)+) => {
        $(pub mod $machine;)+

        pub fn diagrams() -> Vec<(&'static str, String)> {
            vec![$(($machine::State::NAME, mermaid::<$machine::State>())),+]
        }

        #[cfg(test)]
        const SOUNDNESS_OF_EVERY_MACHINE: &[fn()] =
            &[$(tests::assert_the_table_is_sound::<$machine::State>),+];
    };
}

machines! {
    pub mod unit;
    pub mod job;
    pub mod server_readiness;
    pub mod supervised_job;
    pub mod entry;
    pub mod landing;
    pub mod landing_watch;
    pub mod overload_watch;
    pub mod keeper_watch;
    pub mod manager_watch;
    pub mod room_wait;
    pub mod reservation;
    pub mod place_in_line;
    pub mod memory_hold;
    pub mod github;
    pub mod draft_close;
    pub mod claim_request;
    pub mod approach;
    pub mod seat;
    pub mod provider;
    pub mod plan_try;
    pub mod attendance;
    pub mod experiment;
    pub mod improvement;
    pub mod owner_view;
    pub mod fault;
    pub mod move_back;
    pub mod move_out;
    pub mod run_move;
    pub mod run_finish;
    pub mod migration_route;
    pub mod stack_check;
    pub mod company_wait;
    pub mod failed_stack;
    pub mod conflict;
    pub mod kept_still;
    pub mod settle_command;
    pub mod claim_hold;
    pub mod hand_hold;
    pub mod goal_lane;
    pub mod stand_in;
    pub mod own_build;
    pub mod hook_handler;
    pub mod guard_refusal;
    pub mod asked_call;
    pub mod guard_standing;
    pub mod guard_way;
    pub mod guards_watch;
    pub mod opened_session;
    pub mod tools_watch;
    pub mod tool_call;
    pub mod tool_panics;
    pub mod branch_watch;
    pub mod known_branch;
    pub mod known_content;
    pub mod hold_exemption;
    pub mod kept_priority;
    pub mod parked_issue;
    pub mod wish;
    pub mod limit_for_a_while;
    pub mod held_watch;
    pub mod folder_wait;
    pub mod lane_idle;
    pub mod agent_call;
    pub mod shared_change;
    pub mod check_by_eye;
    pub mod check_wait;
    pub mod asked_review;
    pub mod review_finding;
    pub mod look;
    pub mod planned_command;
    pub mod pull_request_wait;
    pub mod pull_request_news;
    pub mod told_message;
    pub mod session_word;
    pub mod follow_up_label;
    pub mod wanted_call;
    pub mod message;
    pub mod question;
    pub mod person_command;
    pub mod file_trust;
    pub mod base_merge;
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::str::FromStr;

    use strum::{Display, EnumIter, EnumString};

    use super::{Illegal, Machine, SOUNDNESS_OF_EVERY_MACHINE, entry, job, mermaid, step, unit};

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, EnumIter)]
    #[strum(serialize_all = "snake_case")]
    enum Unsound {
        Start,
        Stranded,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumIter)]
    #[strum(serialize_all = "snake_case")]
    enum UnsoundEvent {
        Stay,
    }

    impl Machine for Unsound {
        type Event = UnsoundEvent;
        const NAME: &'static str = "unsound";
        const INITIAL: Self = Self::Start;
        const TABLE: &'static [(Self, UnsoundEvent, Self)] = &[
            (Self::Start, UnsoundEvent::Stay, Self::Start),
            (Self::Stranded, UnsoundEvent::Stay, Self::Start),
        ];
    }

    fn assert_every_table_is_sound(tables: &[fn()]) {
        for assert_sound in tables {
            assert_sound();
        }
    }

    pub(super) fn assert_the_table_is_sound<M: Machine + FromStr>() {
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
        assert_every_table_is_sound(SOUNDNESS_OF_EVERY_MACHINE);
    }

    #[test]
    #[should_panic(expected = "unsound: stranded cannot be reached from start")]
    fn the_walk_over_every_machine_fails_on_one_with_an_unreachable_state() {
        let mut tables = SOUNDNESS_OF_EVERY_MACHINE.to_vec();
        tables.push(assert_the_table_is_sound::<Unsound>);
        assert_every_table_is_sound(&tables);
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
}
