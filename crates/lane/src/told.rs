use jiff::Timestamp;
use tracker::{ToSession, ToldMessages};

use crate::journal::InFlight;
use crate::session::Worked;
use crate::{Cx, Error};

impl Cx<'_> {
    fn to_session(&self, effect: i64) -> ToSession {
        ToSession {
            unit: self.unit.id,
            attempt: self.attempt,
            effect,
        }
    }

    pub(crate) fn with_messages_told(
        &mut self,
        mut prompt: String,
        in_flight: InFlight,
    ) -> Result<String, Error> {
        let (to, tag) = (self.to_session(in_flight.effect), self.tag(in_flight.seq));
        let now = self.clock.now();
        let told = ToldMessages::new(self.store).put_in_prompt(to, &tag, now)?;
        for message in told {
            prompt.push_str("\n\n---\n");
            prompt.push_str(&message.for_the_session());
        }
        Ok(prompt)
    }

    pub(crate) fn prompt_was_read(
        &mut self,
        worked: &Worked,
        effect: i64,
        now: Timestamp,
    ) -> Result<(), Error> {
        let never_started = worked.unserved.is_some()
            || jobs::launch_went_unanswered(self.store.sql()?, worked.waited.job.id)?;
        let read = worked.used_a_tool() || !never_started;
        let to = self.to_session(effect);
        Ok(ToldMessages::new(self.store).prompt_was_read(to, read, now)?)
    }
}
