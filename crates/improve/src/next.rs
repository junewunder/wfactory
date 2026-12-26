use jiff::SignedDuration;
use jiff::civil::Date;
use machines::improvement::State;
use mining::{Fix, Past, Pattern};

use crate::answers::{Answer, Answers, Declined};
use crate::cost_before::CostBefore;
use crate::covered::Here;
use crate::taken_out::{Useless, first_to_take_out};

pub const WORTH_A_FIX: SignedDuration = SignedDuration::from_mins(5);

pub struct Suggestion<'a> {
    pub pattern: Pattern<'a>,
    pub fix: Fix,
    pub earlier: Option<Answer>,
    pub declined: Option<Declined>,
}

pub struct PassedOver {
    pub id: String,
    pub covered_by: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Answered {
    pub accepted: usize,
    pub declined: usize,
    pub later: usize,
}

#[derive(Default)]
pub struct Next<'a> {
    pub to_take_out: Option<Useless>,
    pub suggestion: Option<Suggestion<'a>>,
    pub passed_over: Vec<PassedOver>,
    pub answered: Answered,
    pub issues_not_read: Option<String>,
}

pub fn next<'a>(
    past: &'a Past,
    here: &Here<'_>,
    answers: &Answers,
    min_sessions: usize,
    today: Date,
    before: &CostBefore<'_>,
) -> anyhow::Result<Next<'a>> {
    let mut found = Next {
        to_take_out: first_to_take_out(answers, &here.root)?,
        ..Next::default()
    };
    if found.to_take_out.is_some() {
        return Ok(found);
    }
    let offered = here.offered.clone().and(past.calls.offered_lately());
    for pattern in past.costliest_first()? {
        if pattern.cost.lost() < WORTH_A_FIX {
            break;
        }
        if pattern.cost.seen_in < min_sessions {
            continue;
        }
        let id = pattern.id();
        let standing = answers.standing(&id, &pattern.cost, today, before)?;
        match standing.state {
            State::Open => {}
            State::Declined => found.answered.declined += 1,
            State::Later => found.answered.later += 1,
            _ => found.answered.accepted += 1,
        }
        if standing.state != State::Open {
            continue;
        }
        if let Some(covered_by) = here.covers(&pattern, &past.calls, &offered)? {
            found.passed_over.push(PassedOver { id, covered_by });
            continue;
        }
        let fix = past.fix(&pattern.name, min_sessions)?;
        found.suggestion = Some(Suggestion {
            earlier: standing.last.cloned(),
            declined: standing.declined,
            pattern,
            fix,
        });
        break;
    }
    found.issues_not_read = here.issues.not_read();
    Ok(found)
}
