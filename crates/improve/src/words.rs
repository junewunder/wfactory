use jiff::SignedDuration;
use machines::improvement::Event;
use mining::{Cost, CountedIn, EACH_CALL, Fix, Remedy};
use serde_json::{Value, json};

use crate::next::{Answered, Next, Suggestion};
use crate::taken_out::Useless;

pub fn times(count: usize, what: &str) -> String {
    if count == 1 {
        format!("1 {what}")
    } else {
        format!("{count} {what}s")
    }
}

pub fn seen_in(cost: &Cost) -> String {
    times(
        cost.seen_in,
        match cost.counted_in {
            CountedIn::Sessions => "session",
            CountedIn::Units => "unit",
        },
    )
}

fn what_it_cost(cost: &Cost) -> String {
    let not_timed = match cost.calls_not_timed {
        0 => String::new(),
        none if none == cost.calls => String::from(
            " How long it waited for this in them is not known, so the real cost is higher.",
        ),
        some => format!(
            " How long it waited for this in {some} of them is not known, since that is not recorded or other commands ran in the same call."
        ),
    };
    format!(
        "about {:#}: {:#} of waiting, and {:#} for each of {} to make it and read its answer.{not_timed}",
        cost.lost(),
        SignedDuration::from_secs(cost.waited_seconds),
        EACH_CALL,
        times(cost.calls, "call"),
    )
}

fn what_the_fix_costs(fix: &Fix) -> String {
    let every = times(fix.in_sessions().words_in_every_session, "word");
    let applies = times(fix.in_sessions().words_where_it_applies, "word");
    match fix.remedy() {
        Remedy::Check => format!(
            "{every} in every session, its name, and its running time whenever work is checked, which must be measured first."
        ),
        Remedy::Job => {
            format!("{every} in every session, its name. It runs only when a session starts it.")
        }
        Remedy::Tool => {
            format!("{every} in every session for its description, as drafted, called or not.")
        }
        Remedy::Guide => format!(
            "{applies}, as drafted, in each session that does what calls for it, and nothing in the others."
        ),
        Remedy::Guard => {
            let refused = fix.refused().unwrap_or_default();
            format!(
                "{applies} each time it refuses a call, and nothing otherwise. It would have refused {} in {}, of which {} had worked.",
                times(refused.calls, "past call"),
                times(refused.sessions, "session"),
                refused.worked
            )
        }
    }
}

fn came_back(suggestion: &Suggestion<'_>) -> Option<String> {
    let declined = suggestion.declined.as_ref().map(|no| {
        let now = if no.doubled_since {
            ", and at least twice that now"
        } else {
            ""
        };
        format!(
            "It was declined {} It cost about {:#} then{now}.",
            ended(&no.answer.in_words()),
            no.lost_then
        )
    });
    let put_off = suggestion
        .earlier
        .as_ref()
        .filter(|earlier| earlier.answer == Event::PutOff)
        .map(|earlier| format!("It was put off {}", ended(&earlier.in_words())));
    let said: Vec<String> = declined.into_iter().chain(put_off).collect();
    (!said.is_empty()).then(|| format!("Asked before: {}", said.join(" ")))
}

fn ended(sentence: &str) -> String {
    if sentence.ends_with(['.', '!', '?']) {
        sentence.to_owned()
    } else {
        format!("{sentence}.")
    }
}

impl Answered {
    fn in_words(self) -> Option<String> {
        let counts = [
            (self.accepted, "accepted"),
            (self.declined, "declined"),
            (self.later, "put off"),
        ];
        let said: Vec<String> = counts
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, how)| format!("{count} {how}"))
            .collect();
        let how_they_did = if self.accepted > 0 {
            " How those accepted did: improve list."
        } else {
            ""
        };
        (!said.is_empty()).then(|| {
            format!(
                "Answered before and not shown: {}.{how_they_did}",
                said.join(", ")
            )
        })
    }
}

impl Suggestion<'_> {
    fn in_words(&self) -> String {
        let id = self.pattern.id();
        let mut lines = vec![
            format!("{id}, a {} to add", self.fix.remedy()),
            String::new(),
            format!(
                "What recurs: sessions {}: {}",
                self.fix.they_do(),
                self.pattern.title
            ),
            format!(
                "How often: {} in {}",
                times(self.pattern.cost.calls, "time"),
                seen_in(&self.pattern.cost)
            ),
            format!("What it cost: {}", what_it_cost(&self.pattern.cost)),
            format!("What the fix will cost: {}", what_the_fix_costs(&self.fix)),
        ];
        lines.extend(came_back(self));
        lines.push(format!("Why a {}: {}", self.fix.remedy(), self.fix.why()));
        lines.push(format!("\nThe draft:\n\n{}", self.fix.piece()));
        lines.push(format!(
            "Answer with one of:\n  improve accept {id}\n  improve decline {id} --why REASON\n  improve later {id} --until DATE"
        ));
        lines.join("\n")
    }

    fn json(&self) -> Value {
        json!({
            "id": self.pattern.id(),
            "kind": self.pattern.kind,
            "title": self.pattern.title,
            "sessions_do": self.fix.they_do(),
            "cost": self.pattern.cost,
            "lost_seconds": self.pattern.cost.lost().as_secs(),
            "fix": self.fix.remedy(),
            "why": self.fix.why(),
            "draft": self.fix.piece(),
            "fix_costs": self.fix.in_sessions(),
            "guard_would_have_refused": self.fix.refused(),
            "earlier": self.earlier,
            "declined": self.declined.as_ref().map(|no| &no.answer),
        })
    }
}

impl Next<'_> {
    pub fn in_words(&self, days: i64, min_sessions: usize) -> String {
        if let Some(useless) = &self.to_take_out {
            return useless.in_words();
        }
        let mut parts = vec![self.suggestion.as_ref().map_or_else(
            || {
                format!(
                    "Nothing is worth suggesting now: in the last {days} days nothing else recurred in at least {min_sessions} sessions or units and cost {:#} or more.",
                    crate::next::WORTH_A_FIX
                )
            },
            Suggestion::in_words,
        )];
        if !self.passed_over.is_empty() {
            let each = self
                .passed_over
                .iter()
                .map(|passed| format!("  {}: {}", passed.id, passed.covered_by));
            parts.push(
                std::iter::once(String::from(
                    "Passed over, since something covers it already:",
                ))
                .chain(each)
                .collect::<Vec<_>>()
                .join("\n"),
            );
        }
        parts.extend(self.answered.in_words());
        parts.extend(
            self.issues_not_read
                .as_ref()
                .map(|why| format!("Open issues were not looked at: {why}")),
        );
        parts.join("\n\n")
    }

    pub fn json(&self) -> Value {
        let passed_over: Vec<Value> = self
            .passed_over
            .iter()
            .map(|passed| json!({"id": passed.id, "covered_by": passed.covered_by}))
            .collect();
        json!({
            "take_out": self.to_take_out.as_ref().map(Useless::json),
            "suggestion": self.suggestion.as_ref().map(Suggestion::json),
            "passed_over": passed_over,
            "answered": {
                "accepted": self.answered.accepted,
                "declined": self.answered.declined,
                "later": self.answered.later,
            },
            "issues_not_read": self.issues_not_read,
        })
    }
}
