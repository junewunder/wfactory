use machines::improvement::{Event, State};
use mining::{CountedIn, HadIt};
use serde_json::{Value, json};

use crate::answers::{Accepted, in_words};
use crate::look::{Looked, Upkeep};
use crate::words::times;

pub fn verdict_in_words(verdict: Event) -> &'static str {
    match verdict {
        Event::FoundWorked => "worked",
        Event::FoundWorse => "made things worse",
        _ => "no clear effect",
    }
}

pub fn evidence(looked: &Looked) -> String {
    let what = match looked.counted_in {
        CountedIn::Sessions => "session",
        CountedIn::Units => "unit",
    };
    let of = |side: HadIt| format!("{} of {}", side.sessions, times(side.judged, what));
    let because = looked.because.as_ref();
    let because = because.map_or_else(String::new, |because| format!(", and {because}"));
    format!(
        "The pattern was in {} before it and {} with it{because}. It has been there since {}, for {}.",
        of(looked.before),
        of(looked.after),
        looked.in_use_since,
        times(looked.ran_with_it, "session"),
    )
}

impl Upkeep {
    pub fn in_words(&self, looked: &Looked) -> String {
        let mut said = Vec::new();
        if self.words_in_every_session > 0 {
            said.push(format!(
                "{} in every session, as drafted",
                times(self.words_in_every_session, "word")
            ));
        }
        if self.words_each_time > 0 {
            let each = times(self.words_each_time, "word");
            said.push(match self.times {
                Some(count) => format!(
                    "{each} each time it applies, which was {} in {}",
                    times(usize::try_from(count).unwrap_or(usize::MAX), "time"),
                    times(looked.ran_with_it, "session")
                ),
                None => format!("{each} each time it applies, and how often that was is unknown"),
            });
        }
        if said.is_empty() {
            return String::from("not known");
        }
        said.join(", and ")
    }
}

pub fn label(accepted: &Accepted<'_>) -> String {
    let verdict = accepted.looked().map(|(event, _)| verdict_in_words(event));
    match (accepted.state, verdict) {
        (State::Accepted, _) => String::from("too early"),
        (State::Kept | State::TakenOut, Some(verdict)) => {
            format!("{verdict}, {}", in_words(accepted.state))
        }
        (_, Some(verdict)) => verdict.to_owned(),
        (state, None) => in_words(state),
    }
}

pub fn line(accepted: &Accepted<'_>, too_early: Option<&str>) -> String {
    let id = accepted.id;
    let mut lines = Vec::new();
    match accepted.looked() {
        Some((_, looked)) => {
            lines.push(format!("{id}: {} ({})", label(accepted), looked.piece));
            lines.push(format!("  {}", evidence(looked)));
            lines.push(format!("  It costs: {}", looked.costs.in_words(looked)));
        }
        None => lines.push(format!("{id}: {}", label(accepted))),
    }
    lines.extend(too_early.map(|why| format!("  {why}")));
    if let (State::Kept | State::TakenOut, Some(last)) = (accepted.state, accepted.last()) {
        lines.push(format!(
            "  {} {}",
            in_words(accepted.state),
            last.in_words()
        ));
    }
    lines.join("\n")
}

pub fn as_json(accepted: &Accepted<'_>, too_early: Option<&str>) -> Value {
    let looked = accepted.looked();
    json!({
        "id": accepted.id,
        "state": accepted.state.to_string(),
        "verdict": looked.map_or("too early", |(event, _)| verdict_in_words(event)),
        "looked": looked.map(|(_, looked)| looked),
        "too_early": too_early,
        "why": accepted.last().and_then(|last| last.why.as_ref()),
    })
}
