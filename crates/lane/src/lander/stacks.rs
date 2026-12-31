use rusqlite::{OptionalExtension, params};
use tracker::Taken;

use super::{
    BranchWatch, Desk, Entry, LanderSettled, Landing, settle, settle_after_stopping,
    stop_what_its_lane_left,
};
use crate::check::Check;
use crate::land::stack::{Member, Stack, StackEnded, StackFate};
use crate::land::{LAND_ROUNDS, Refusal};
use crate::lander_of::LanderOf;
use crate::{Error, Setup, Stop};

#[derive(Debug, Default)]
pub(crate) struct Sizes {
    next: Vec<usize>,
    moves: u32,
}

impl Sizes {
    pub(super) fn take(&mut self, most: u32) -> usize {
        let most = usize::try_from(most).unwrap_or(usize::MAX).max(1);
        self.next.pop().map_or(most, |size| size.clamp(1, most))
    }

    fn split(&mut self, members: usize) {
        self.next.push((members / 2).max(1));
        self.next.push(members.div_ceil(2));
    }

    fn again(&mut self, members: usize) {
        self.next.push(members);
    }

    fn moved(&mut self, members: usize) {
        self.moves += 1;
        if self.moves < LAND_ROUNDS {
            self.again(members);
        } else {
            self.split(members);
        }
    }

    fn landed(&mut self, left_out: usize) {
        self.moves = 0;
        self.one_by_one(left_out);
    }

    fn one_by_one(&mut self, members: usize) {
        self.next.extend(std::iter::repeat_n(1, members));
    }
}

pub(super) struct Together {
    pub(super) stack: Stack,
    present: Vec<Entry>,
}

pub(super) enum Arranged {
    Alone(Vec<Taken>),
    Stacked {
        together: Box<Together>,
        alone: Vec<Taken>,
    },
}

enum Begun {
    Nothing,
    Something,
    Leads(Stack),
}

fn begun(setup: &Setup<'_>, taken: &Taken) -> Result<Begun, Error> {
    let (unit, attempt) = (taken.unit.id, taken.candidate.attempt);
    let Some(steps_from) = taken.candidate.steps_from else {
        return Ok(Begun::Something);
    };
    let conn = setup.store.sql()?;
    if let Some(stack) = Stack::led_by(conn, unit, attempt, steps_from)? {
        return Ok(Begun::Leads(stack));
    }
    let any: Option<i64> = conn
        .query_row(
            "SELECT id FROM effect WHERE unit = ?1 AND attempt = ?2 AND seq >= ?3 LIMIT 1",
            params![unit.0, attempt, steps_from],
            |row| row.get(0),
        )
        .optional()?;
    Ok(any.map_or(Begun::Nothing, |_| Begun::Something))
}

pub(super) fn can_stack(setup: &Setup<'_>, taken: &Taken) -> Result<bool, Error> {
    if setup.settings.lands_in_stacks_of < 2
        || setup.scopes.is_some()
        || setup.repo.fork.is_some()
        || tracker::fence_of(setup.store.sql()?, taken.unit.id)?.is_some()
    {
        return Ok(false);
    }
    let checks = super::handed_off_checks(&taken.candidate).unwrap_or_default();
    let judges_a_stack = |check: &Check| match check {
        Check::Run(run) => setup.settings.stacks_unkeyed_checks || run.keyed.is_some(),
        Check::MayChange(_) => false,
    };
    Ok(!checks.is_empty() && checks.iter().all(judges_a_stack))
}

fn joins(setup: &Setup<'_>, taken: &Taken) -> Result<Option<Entry>, Error> {
    if taken.unit.state != machines::unit::State::Landing
        || !matches!(begun(setup, taken)?, Begun::Nothing)
        || !can_stack(setup, taken)?
    {
        return Ok(None);
    }
    Ok(Entry::of(taken.clone(), None).ok())
}

pub(super) fn arrange(setup: &Setup<'_>, batch: Vec<Taken>) -> Result<Arranged, Error> {
    if let Some(stack) = led_in(setup, &batch)? {
        let (inside, alone): (Vec<_>, Vec<_>) = batch
            .into_iter()
            .partition(|taken| stack.holds(taken.candidate.id));
        let present = inside
            .into_iter()
            .map(|taken| Entry::of(taken, None))
            .collect::<Result<_, _>>()?;
        return Ok(Arranged::Stacked {
            together: Box::new(Together { stack, present }),
            alone,
        });
    }
    let mut present = Vec::new();
    let mut alone = Vec::new();
    for taken in &batch {
        match joins(setup, taken)? {
            Some(entry) => present.push(entry),
            None => alone.push(taken.clone()),
        }
    }
    if present.len() < 2 {
        return Ok(Arranged::Alone(batch));
    }
    let mut checks: Vec<Check> = Vec::new();
    for check in present.iter().flat_map(|entry| &entry.checks) {
        if !checks.contains(check) {
            checks.push(check.clone());
        }
    }
    let members = present
        .iter()
        .map(|entry| Member {
            unit: entry.unit.id,
            attempt: entry.attempt,
            candidate: entry.candidate,
            commit: entry.checked.commit().to_owned(),
        })
        .collect();
    Ok(Arranged::Stacked {
        together: Box::new(Together {
            stack: Stack { members, checks },
            present,
        }),
        alone,
    })
}

fn led_in(setup: &Setup<'_>, batch: &[Taken]) -> Result<Option<Stack>, Error> {
    for taken in batch {
        if let Begun::Leads(stack) = begun(setup, taken)? {
            return Ok(Some(stack));
        }
    }
    Ok(None)
}

impl Together {
    pub(super) fn leaves_its_stack(
        self,
        setup: &mut Setup<'_>,
        error: &Error,
    ) -> Vec<LanderSettled> {
        setup.watched.stacks.split(self.stack.members.len());
        let why = format!("a job one of its stack left running did not stop: {error}");
        self.present
            .into_iter()
            .map(|entry| {
                let left = Ok(Err(Refusal::LeftTheStack { why: why.clone() }));
                settle(setup, entry.unit.id, entry.attempt, entry.candidate, left)
            })
            .collect()
    }

    pub(super) fn land(
        mut self,
        setup: &mut Setup<'_>,
        of: &LanderOf,
        branch: &mut BranchWatch,
    ) -> Vec<LanderSettled> {
        let leads = |entry: &Entry| {
            self.stack
                .members
                .first()
                .is_some_and(|first| first.candidate == entry.candidate)
        };
        let Some(lead) = self.present.iter().position(leads) else {
            return Vec::new();
        };
        let lead = self.present.remove(lead);
        let began = setup.clock.now();
        let mut desk = Desk {
            setup,
            lander: of,
            preview: None,
        };
        let ended = desk.land(&lead, |cx| {
            let ended = cx.land_stack(&self.stack)?;
            let own = cx.ends_in_a_stack(&ended, lead.candidate, began);
            Ok((ended, own))
        });
        let mut landings: Vec<(Entry, Landing)> = Vec::new();
        for entry in self.present {
            let landing = match &ended {
                Ok((ended, _)) => desk.land(&entry, |cx| {
                    cx.ends_in_a_stack(ended, entry.candidate, began)
                }),
                Err(stop) => Ok(Err(Refusal::LeftTheStack {
                    why: format!("the stack it was in stopped: {stop}"),
                })),
            };
            landings.push((entry, landing));
        }
        let members = self.stack.members.len();
        plans_the_next(&mut setup.watched.stacks, members, ended.as_ref());
        says_how_it_ended(&lead, members, ended.as_ref());
        landings.push((lead, ended.and_then(|(_, own)| own)));
        landings
            .into_iter()
            .map(|(entry, landing)| {
                if let Err(Stop::Broken(error)) = &landing {
                    crate::outage::began_if_unanswered(setup, error, began);
                }
                let (unit, attempt, candidate) = (entry.unit.id, entry.attempt, entry.candidate);
                let settled = match landing {
                    Err(Stop::Broken(error)) => {
                        let stopped = stop_what_its_lane_left(setup, unit, attempt)
                            .map_err(|error| error.to_string());
                        let left = Ok(Err(Refusal::LeftTheStack {
                            why: format!("the stack it was in stopped: {error}"),
                        }));
                        settle_after_stopping(setup, unit, attempt, candidate, left, stopped)
                    }
                    landing => settle(setup, unit, attempt, candidate, landing),
                };
                branch.saw(&settled);
                settled
            })
            .collect()
    }
}

type Ended<'e> = Result<&'e (StackEnded, Landing), &'e Stop>;

fn plans_the_next(sizes: &mut Sizes, members: usize, ended: Ended<'_>) {
    match ended {
        Ok((ended, _)) => match ended.fate {
            StackFate::Landed => sizes.landed(ended.left_out_count()),
            StackFate::Splits => sizes.split(members),
            StackFate::Moved => sizes.moved(members),
            StackFate::Recalled => sizes.again(members.saturating_sub(1).max(1)),
        },
        Err(Stop::Recalled | Stop::ClaimLost) => sizes.again(members.saturating_sub(1).max(1)),
        Err(_) => sizes.split(members),
    }
}

fn says_how_it_ended(lead: &Entry, members: usize, ended: Ended<'_>) {
    let (outcome, why) = match ended {
        Ok((ended, _)) => (
            match ended.fate {
                StackFate::Landed => "landed",
                StackFate::Splits => "splits",
                StackFate::Moved => "moved",
                StackFate::Recalled => "recalled",
            },
            ended.why.clone(),
        ),
        Err(stop) => ("stopped", stop.to_string()),
    };
    tracing::info!(
        name: "stack.ended",
        unit = lead.unit.id.0,
        attempt = lead.attempt,
        members,
        placed = ended.ok().map(|(ended, _)| ended.placed_count()),
        outcome,
        why,
        "stack.ended"
    );
}

#[cfg(test)]
mod tests {
    use super::Sizes;

    #[test]
    fn a_failed_stack_is_tried_in_halves_down_to_single_changes_and_then_at_full_size() {
        let mut sizes = Sizes::default();
        assert_eq!(sizes.take(8), 8);
        sizes.split(8);
        assert_eq!(sizes.take(8), 4);
        sizes.split(4);
        assert_eq!([(); 4].map(|()| sizes.take(8)), [2, 2, 4, 8]);
        sizes.split(3);
        assert_eq!([(); 3].map(|()| sizes.take(8)), [2, 1, 8]);
    }

    #[test]
    fn a_stack_whose_branch_keeps_moving_is_split_until_each_change_has_its_bounded_rounds_alone() {
        let mut sizes = Sizes::default();
        let mut stacked = 0;
        loop {
            let size = sizes.take(8);
            if size == 1 {
                break;
            }
            stacked += 1;
            assert!(stacked < 10, "the stack is checked without end");
            sizes.moved(size);
        }
        assert_eq!(stacked, 5);
        sizes.landed(0);
        sizes.moved(6);
        assert_eq!(sizes.take(8), 6);
    }

    #[test]
    fn a_change_left_out_of_a_stack_lands_alone_next() {
        let mut sizes = Sizes::default();
        sizes.one_by_one(2);
        assert_eq!([(); 3].map(|()| sizes.take(5)), [1, 1, 5]);
    }
}
