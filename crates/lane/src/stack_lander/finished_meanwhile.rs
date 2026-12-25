use super::{Finished, Gated, StackGate, StackLander, StackRound, numbers};
use crate::{Error, ToGate};

pub(super) enum Joined {
    Group(Vec<Finished>),
    Stopped { why: String },
}

impl StackLander {
    pub(super) fn joined_by_what_finished_meanwhile<E: From<Error>>(
        &mut self,
        sorted: Vec<Finished>,
        round: &mut StackRound,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Joined, E> {
        let room = self.most.saturating_sub(sorted.len());
        if !self.quick_check_first || sorted.is_empty() || room == 0 {
            return Ok(Joined::Group(sorted));
        }
        let mut meanwhile = match self.finished_meanwhile() {
            Ok(meanwhile) => meanwhile,
            Err(why) => {
                tracing::warn!(name: "stack_lander.finished_meanwhile_not_read", why = %why, "stack_lander.finished_meanwhile_not_read");
                return Ok(Joined::Group(sorted));
            }
        };
        meanwhile.truncate(room);
        if meanwhile.is_empty() {
            return Ok(Joined::Group(sorted));
        }
        let asked: Vec<Finished> = sorted.iter().chain(&meanwhile).cloned().collect();
        let Some(stack) = self.stacked(&asked, round, &mut Vec::new())? else {
            return Ok(Joined::Group(sorted));
        };
        let on = numbers(&stack.on);
        meanwhile.retain(|one| on.contains(&one.number()));
        if meanwhile.is_empty() {
            return Ok(Joined::Group(sorted));
        }
        let gated = self.gated(&stack, StackGate::Quick, gate)?;
        if let Gated::Stopped { why } = gated {
            return Ok(Joined::Stopped { why });
        }
        let joins = gated.passed_by(StackGate::Quick).is_some();
        tracing::info!(name: "stack_lander.finished_during_the_sort", sorted = ?numbers(&sorted), meanwhile = ?numbers(&meanwhile), joins, "stack_lander.finished_during_the_sort");
        let mut group = sorted;
        if joins {
            group.append(&mut meanwhile);
        }
        Ok(Joined::Group(group))
    }

    fn finished_meanwhile(&mut self) -> Result<Vec<Finished>, Error> {
        let (mut finished, _) = self.finished_and_not()?;
        let waiting = self.still_to_land.get_or_insert_default();
        finished.retain(|one| !waiting.contains_key(&one.number()));
        waiting.extend(finished.iter().map(Finished::key));
        Ok(finished)
    }
}
