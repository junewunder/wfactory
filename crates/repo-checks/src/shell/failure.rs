use super::{Joint, Ran};
use crate::{paths, tools};

const FAIL: &str = "false";
const LEAVE: &[&str] = &["exit", "return"];
const REPLACES_THE_SHELL: &str = "exec";
const THE_LAST_STATUS: &str = "$?";
const CLOSE_A_COMPOUND: &[&str] = &["fi", "done", "esac", "}"];
const OPEN_ANOTHER_COMPOUND: &[&str] = &["for", "case", "select", "function"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Head {
    If,
    Elif,
    While,
    Until,
}

#[derive(Debug, Default)]
pub struct Lead {
    pub opens: usize,
    pub head: Option<Head>,
    pub is_negated: bool,
    pub starts_a_branch: bool,
    is_otherwise: bool,
    may_not_run_once: bool,
}

impl Lead {
    pub fn of(words: &[String]) -> (Lead, &[String]) {
        let mut lead = Lead::default();
        let mut rest = words;
        while let Some((first, after)) = rest.split_first() {
            match first.as_str() {
                "if" => lead.opens_with(Head::If),
                "while" => lead.opens_with(Head::While),
                "until" => lead.opens_with(Head::Until),
                "{" => lead.opens += 1,
                "elif" => lead.head = Some(Head::Elif),
                "then" | "do" => lead.starts_a_branch = true,
                "else" => lead.is_otherwise = true,
                "!" => lead.is_negated = !lead.is_negated,
                _ => break,
            }
            rest = after;
        }
        let opens_another = rest
            .first()
            .is_some_and(|first| OPEN_ANOTHER_COMPOUND.contains(&first.as_str()))
            || (rest.len() > 1 && rest.last().is_some_and(|last| last == "{"));
        if opens_another {
            lead.opens += 1;
            lead.may_not_run_once = true;
        }
        (lead, rest)
    }

    pub fn is_the_body_of_a_function(&mut self) {
        self.may_not_run_once = true;
    }

    fn opens_with(&mut self, head: Head) {
        self.opens += 1;
        self.may_not_run_once |= head != Head::If;
        self.head = Some(head);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leaves {
    WithAFailure,
    WithTheLastStatus,
    Perhaps,
    Passing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Tests,
    Fails,
    Leaves(Leaves),
    Closes,
    OnlySetsUp,
    Works,
}

impl Role {
    pub fn of(words: &[String]) -> Role {
        let Some((first, given)) = words.split_first() else {
            return Role::OnlySetsUp;
        };
        let program = paths::file_name(first);
        if program == FAIL {
            Role::Fails
        } else if LEAVE.contains(&program) {
            Role::Leaves(match given.first().map(String::as_str) {
                None | Some(THE_LAST_STATUS) => Leaves::WithTheLastStatus,
                Some(status) if status.chars().all(|c| c == '0') => Leaves::Passing,
                Some(status) if status.chars().all(|c| c.is_ascii_digit()) => Leaves::WithAFailure,
                Some(_) => Leaves::Perhaps,
            })
        } else if program == REPLACES_THE_SHELL {
            Role::Leaves(Leaves::Passing)
        } else if tools::is_a_test(program) {
            Role::Tests
        } else if CLOSE_A_COMPOUND.contains(&program) {
            Role::Closes
        } else if tools::only_sets_up(program) {
            Role::OnlySetsUp
        } else {
            Role::Works
        }
    }

    pub fn may_leave_without_failing(self, before: Option<Joint>) -> bool {
        match self {
            Role::Leaves(Leaves::Passing | Leaves::Perhaps) => true,
            Role::Leaves(Leaves::WithTheLastStatus) => before != Some(Joint::Or),
            _ => false,
        }
    }

    fn may_fail_the_text(self, before: Option<Joint>) -> bool {
        match self {
            Role::Fails | Role::Leaves(Leaves::WithAFailure | Leaves::Perhaps) => true,
            Role::Leaves(Leaves::WithTheLastStatus) => before == Some(Joint::Or),
            _ => false,
        }
    }

    fn can_be_missed(self) -> bool {
        matches!(self, Role::Tests | Role::Works)
    }
}

pub struct Command {
    pub ran: Option<Ran>,
    pub joint: Joint,
    pub lead: Lead,
    pub role: Role,
    pub is_plain: bool,
    pub was_plain_before: bool,
    pub is_in_a_condition: bool,
    pub may_end_the_text_without_failing: bool,
    pub depth: usize,
    pub parentheses: usize,
}

#[derive(Default)]
struct Decided {
    by: Vec<(usize, bool)>,
    is_told: bool,
    may_not_be_reached: bool,
}

impl Decided {
    fn add(&mut self, at: usize, command: &Command, when_it_passes: bool) {
        let when_it_passes = when_it_passes != command.lead.is_negated;
        self.is_told |= command.role.can_be_missed() || !when_it_passes;
        self.by.push((at, when_it_passes));
    }
}

fn what_decides(commands: &[Command], failure: usize) -> Decided {
    let mut decided = Decided::default();
    let mut level = commands[failure].depth;
    let mut is_joined = true;
    let mut joint_beside = None;
    let mut is_in_the_condition = false;
    let mut is_otherwise = false;
    for at in (0..=failure).rev() {
        let command = &commands[at];
        if command.depth > level {
            if is_joined && matches!(command.joint, Joint::And | Joint::Or) {
                let nearest = *joint_beside.get_or_insert(command.joint);
                decided.add(at, command, nearest == Joint::And);
                decided.may_not_be_reached = true;
            }
            is_joined = false;
            if decided.is_told {
                break;
            }
            continue;
        }
        if at != failure {
            if is_joined {
                match command.joint {
                    Joint::And | Joint::Or => {
                        let nearest = *joint_beside.get_or_insert(command.joint);
                        decided.add(at, command, nearest == Joint::And);
                    }
                    Joint::Pipe => {}
                    Joint::Next | Joint::Loses => is_joined = false,
                }
            } else if is_in_the_condition {
                let is_until = command.lead.head == Some(Head::Until);
                decided.add(at, command, is_otherwise == is_until);
            }
        }
        let ends_what_is_joined = !is_joined && !is_in_the_condition;
        if decided.is_told && ends_what_is_joined {
            break;
        }
        if let Some(head) = command.lead.head {
            decided.may_not_be_reached |= head == Head::Elif;
            is_in_the_condition = false;
            is_otherwise |= head == Head::Elif;
            is_joined = false;
        }
        if command.lead.opens > 0 {
            decided.may_not_be_reached |= command.lead.may_not_run_once;
            level = level.saturating_sub(command.lead.opens);
            is_joined = true;
            joint_beside = None;
            is_otherwise = false;
        }
        let starts_a_branch = command.lead.starts_a_branch || command.lead.is_otherwise;
        if starts_a_branch {
            is_joined = false;
            is_in_the_condition = command.lead.starts_a_branch;
            is_otherwise |= command.lead.is_otherwise;
        }
        let is_past_a_part = command.lead.head.is_some() || command.lead.opens > 0;
        if decided.is_told && (is_past_a_part || starts_a_branch) {
            break;
        }
    }
    decided
}

fn surely_fails_the_text(commands: &[Command], failure: usize, decided: &Decided) -> bool {
    let command = &commands[failure];
    let is_lost = |joint| matches!(joint, Joint::Pipe | Joint::Loses);
    let [(by, _)] = decided.by.as_slice() else {
        return false;
    };
    command.role == Role::Leaves(Leaves::WithAFailure)
        && command.parentheses == 0
        && !decided.may_not_be_reached
        && commands[*by].was_plain_before
        && !commands[*by + 1..failure]
            .iter()
            .any(|between| between.may_end_the_text_without_failing)
        && !by
            .checked_sub(1)
            .is_some_and(|before| matches!(commands[before].joint, Joint::And | Joint::Or))
        && !is_lost(commands[*by].joint)
        && !is_lost(command.joint)
        && !commands[failure..]
            .iter()
            .any(|after| after.role == Role::Closes && is_lost(after.joint))
}

pub struct Status {
    pub at: usize,
    pub exits_on_error: bool,
    pub joint: Joint,
}

fn failures(commands: &[Command], shells: &[Vec<Status>]) -> Vec<bool> {
    let mut fails = vec![false; commands.len()];
    let mut ignores_errexit = vec![false; commands.len()];
    if let Some(last) = shells.last().and_then(|shell| shell.last()) {
        fails[last.at] = true;
    }
    for shell in shells.iter().rev() {
        let Some(last) = shell.last().filter(|last| fails[last.at]) else {
            continue;
        };
        let tested = ignores_errexit[last.at];
        let ends = |status: &Status| matches!(status.joint, Joint::Next | Joint::Loses);
        for list in shell.split_inclusive(ends) {
            let end = &list[list.len() - 1];
            let can_pass_after_failure = list
                .iter()
                .any(|status| matches!(status.joint, Joint::Or | Joint::Loses));
            let has_and = list.iter().any(|status| status.joint == Joint::And);
            for status in list {
                ignores_errexit[status.at] = tested || status.joint == Joint::And;
                let exits = !tested && status.exits_on_error && status.at == end.at && !has_and;
                fails[status.at] = !can_pass_after_failure
                    && status.joint != Joint::Pipe
                    && (end.at == last.at || exits);
            }
        }
    }
    for (command, fails) in commands.iter().zip(&mut fails) {
        *fails &= command.is_plain;
    }
    fails
}

pub fn told(commands: Vec<Command>, shells: Vec<Vec<Status>>) -> Vec<Ran> {
    let mut fails = failures(&commands, &shells);
    let mut asserts = vec![false; commands.len()];
    let mut when_it_passes = vec![None; commands.len()];
    let last = commands
        .iter()
        .rposition(|command| command.role != Role::Closes)
        .unwrap_or(0);
    let mut from = 0;
    while from < commands.len() {
        let end = commands[from..]
            .iter()
            .position(|command| matches!(command.joint, Joint::Next | Joint::Loses))
            .map_or(commands.len(), |ends| from + ends + 1);
        let list = &commands[from..end];
        let has = |list: &[Command], joints: &[Joint]| {
            list.iter().any(|command| joints.contains(&command.joint))
        };
        for (at, command) in list.iter().enumerate() {
            let is_the_last = at + 1 == list.len();
            asserts[from + at] = command.role == Role::Tests
                && !command.is_in_a_condition
                && !has(&list[at..], &[Joint::Or, Joint::Pipe, Joint::Loses])
                && ((is_the_last && !command.lead.is_negated) || end > last);
        }
        from = end;
    }
    for at in 0..commands.len() {
        let before = at.checked_sub(1).map(|before| commands[before].joint);
        if !commands[at].role.may_fail_the_text(before) {
            continue;
        }
        let decided = what_decides(&commands, at);
        asserts[at] = !decided.is_told;
        for (by, passes) in &decided.by {
            asserts[*by] |= commands[*by].role == Role::Tests;
            when_it_passes[*by].get_or_insert(*passes);
        }
        if let [(by, _)] = decided.by.as_slice() {
            fails[*by] |= surely_fails_the_text(&commands, at, &decided);
        }
    }
    commands
        .into_iter()
        .enumerate()
        .filter_map(|(at, command)| {
            let is_negated = command.lead.is_negated && !command.is_in_a_condition;
            Some(Ran {
                fails_the_text: fails[at],
                asserts: asserts[at],
                fails_when_it_passes: when_it_passes[at].unwrap_or(is_negated),
                ..command.ran?
            })
        })
        .collect()
}
