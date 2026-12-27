use serde::Serialize;
use tracker::{GivenIn, ToldMessage, ToldMessages, UnitId};

use super::local_times::LocalTimes;
use crate::commands::{Call, open_store};
use crate::output::Render;

pub(super) fn tell(id: UnitId, text: &str, call: Call<'_>) -> anyhow::Result<()> {
    let mut store = open_store(call.state_dir, call.now)?;
    let told = ToldMessages::new(&mut store).tell(id, text, call.acting, call.now)?;
    call.out.show(&Told(told))
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Told(ToldMessage);

impl Render for Told {
    fn human(&self) -> String {
        format!(
            "unit {0}: kept for its session, which gets it with the next answer of a wf tool. If none comes, the unit's next session gets it in its prompt. tracker show {0} tells when it was given",
            self.0.unit
        )
    }
}

pub(super) fn told_line(message: &ToldMessage, times: &mut LocalTimes) -> String {
    let told_at = times.say(message.told_at);
    let given = match &message.given {
        None => String::from("not given yet"),
        Some(given) => {
            let place = match &given.given_in {
                GivenIn::AnswerOf(tool) => format!("in an answer of {tool}"),
                GivenIn::PromptOfJob(_) => String::from("in the prompt"),
            };
            format!(
                "given to the session of attempt {} {place} at {}",
                given.attempt,
                times.say(given.at)
            )
        }
    };
    format!(
        "told by {} at {told_at}, {given}: {}",
        tracker::actor_in_words(&message.told_by),
        message.text
    )
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use jiff::tz::TimeZone;
    use machines::told_message::State;
    use tracker::{GivenIn, GivenTo, ToldMessage, UnitId};

    use super::told_line;
    use crate::commands::tracker_command::local_times::LocalTimes;

    #[test]
    fn show_says_whether_when_and_how_a_message_was_given() {
        let mut message = ToldMessage {
            id: 1,
            unit: UnitId(3),
            text: String::from("leave the printer alone"),
            told_by: String::from("owner"),
            told_at: Timestamp::UNIX_EPOCH,
            why: String::new(),
            state: State::Waiting,
            given: None,
        };
        assert_eq!(
            told_line(&message, &mut LocalTimes::new(TimeZone::UTC)),
            "told by the operator at 1970-01-01 00:00:00 UTC, not given yet: leave the printer alone"
        );
        for (given_in, place) in [
            (
                GivenIn::AnswerOf(String::from("run_check")),
                "in an answer of run_check",
            ),
            (
                GivenIn::PromptOfJob(String::from("t3.a2.s4")),
                "in the prompt",
            ),
        ] {
            message.given = Some(GivenTo {
                at: Timestamp::from_second(60).unwrap(),
                attempt: 2,
                effect: 9,
                given_in,
            });
            assert_eq!(
                told_line(&message, &mut LocalTimes::new(TimeZone::UTC)),
                format!(
                    "told by the operator at 1970-01-01 00:00:00 UTC, given to the session of attempt 2 {place} at 00:01:00: leave the printer alone"
                )
            );
        }
    }
}
