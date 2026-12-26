use jiff::Timestamp;

use crate::exchanges::{Part, Question, RefusedCall, Reply, Unanswered};
use crate::recap::{Recap, letters_in, minute, on_one_line};

const QUESTIONS: &str = "Questions put to a person";
const REFUSED: &str = "Calls a person refused";
const SOME_UNREAD: &str =
    "- whether a subagent put more questions or was refused more calls is not known";

const NOT_KEPT: &str = "Questions put to a person and calls they refused: not known, as this recap was written before recaps kept them";

struct Told {
    at: Timestamp,
    lines: Vec<String>,
}

fn place(call: Option<&String>, subagent: Option<&String>) -> String {
    let call = call.map_or_else(
        || String::from("a call without an id"),
        |call| format!("call {call}"),
    );
    match subagent {
        Some(subagent) => format!("({call}, by the subagent {subagent})"),
        None => format!("({call})"),
    }
}

fn why(unanswered: Unanswered) -> &'static str {
    match unanswered {
        Unanswered::NoAnswerSeen => "unanswered",
        Unanswered::RanOutOfTime => "unanswered: it ran out of time",
        Unanswered::Skipped => "unanswered: it was skipped",
        Unanswered::Dismissed => "unanswered: it was dismissed",
        Unanswered::WroteAMessageInstead => "unanswered: a message was written instead",
    }
}

pub fn told_part(part: &Part) -> Vec<String> {
    let mut lines = vec![format!("  - {}", on_one_line(&part.question))];
    let mut say = |what: &str, text: &str| {
        lines.push(format!("    - {what}: {}", on_one_line(text)));
    };
    for option in &part.options {
        match option.description.trim().is_empty() {
            true => say("offered", &option.label),
            false => say(
                "offered",
                &format!("{} ({})", option.label, option.description),
            ),
        }
    }
    match &part.reply {
        Reply::Chose(chosen) => chosen.iter().for_each(|one| say("chose", one)),
        Reply::Typed(typed) => say("typed", typed),
        Reply::ChoseAndTyped(both) => say("chose and typed", both),
        Reply::Unanswered(unanswered) => lines.push(format!("    - {}", why(*unanswered))),
        Reply::NotKnown => lines.push(String::from("    - what was answered is not known")),
    }
    if let Some(note) = &part.note {
        lines.push(format!("    - noted: {}", on_one_line(note)));
    }
    lines
}

fn told_question(question: &Question) -> Told {
    let asked = minute(question.at);
    let place = place(question.call.as_ref(), question.subagent.as_ref());
    let has_a_reply = question.typed_instead.is_some()
        || question
            .parts
            .iter()
            .any(|part| !matches!(part.reply, Reply::Unanswered(_) | Reply::NotKnown));
    let when = match question.ended_at {
        Some(ended) if has_a_reply => format!("- {asked}, replied to {} {place}", minute(ended)),
        _ => format!("- {asked} {place}"),
    };
    let mut lines = vec![when];
    lines.extend(question.parts.iter().flat_map(told_part));
    if let Some(typed) = &question.typed_instead {
        lines.push(format!("  - typed instead: {}", on_one_line(typed)));
    }
    Told {
        at: question.at,
        lines,
    }
}

fn told_refusal(refused: &RefusedCall) -> Told {
    let place = place(refused.call.as_ref(), refused.subagent.as_ref());
    let at = minute(refused.at);
    let mut lines = vec![format!("- {at} {} {place}", refused.what)];
    if let Some(reason) = &refused.reason {
        lines.push(format!("  - saying: {}", on_one_line(reason)));
    }
    Told {
        at: refused.at,
        lines,
    }
}

fn listed(heading: &str, every: &[Told], shown: impl Fn(&Told) -> bool) -> Vec<String> {
    if every.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![format!("{heading} ({})", every.len())];
    let mut left_out = 0;
    for told in every {
        match shown(told) {
            true => lines.extend(told.lines.iter().cloned()),
            false => left_out += 1,
        }
    }
    if left_out > 0 {
        lines.push(format!("- {left_out} not shown here"));
    }
    lines
}

pub fn told_whole(recap: &Recap, within: Option<usize>) -> Vec<String> {
    let Some(exchanges) = &recap.exchanges else {
        let lines = vec![NOT_KEPT.to_owned()];
        let fits = within.is_none_or(|letters| letters_in(&lines) <= letters);
        return if fits { lines } else { Vec::new() };
    };
    let questions: Vec<Told> = exchanges.questions.iter().map(told_question).collect();
    let refused: Vec<Told> = exchanges.refused.iter().map(told_refusal).collect();
    let mut latest_first: Vec<&Told> = questions.iter().chain(&refused).collect();
    latest_first.sort_by_key(|told| std::cmp::Reverse(told.at));
    let with_the_latest = |count: usize| {
        let latest = &latest_first[..count];
        let shown = |told: &Told| latest.iter().any(|one| std::ptr::eq(*one, told));
        let mut lines = listed(QUESTIONS, &questions, shown);
        lines.extend(listed(REFUSED, &refused, shown));
        lines.extend(exchanges.some_unread.then(|| SOME_UNREAD.to_owned()));
        lines
    };
    let all = latest_first.len();
    let Some(letters) = within else {
        return with_the_latest(all);
    };
    (0..=all)
        .rev()
        .map(with_the_latest)
        .find(|lines| letters_in(lines) <= letters)
        .unwrap_or_default()
}
