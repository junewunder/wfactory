use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::Path;

use jiff::Timestamp;
use lane::Forgotten;
use tracker::{Sought, plain_question};

use crate::exchanges::{Part, Question, RefusedCall, Reply};
use crate::kept::every_kept;
use crate::recap::{Recap, minute, on_one_line};
use crate::told_whole::told_part;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum About {
    Question(String),
    Call(String),
}

struct Said {
    at: Timestamp,
    session: String,
    about: About,
    words: String,
    lines: Vec<String>,
}

struct Group {
    matched: usize,
    newest_first: Vec<Said>,
}

fn given(words: Option<&String>) -> Option<&String> {
    words.filter(|words| !words.trim().is_empty())
}

fn words_of_the_reply(part: &Part) -> Option<String> {
    match &part.reply {
        Reply::Chose(chosen) => Some(chosen.join(" ")),
        Reply::Typed(words) | Reply::ChoseAndTyped(words) => Some(words.clone()),
        Reply::Unanswered(_) | Reply::NotKnown => None,
    }
}

fn answers_in(question: &Question, session: &str) -> Vec<Said> {
    let instead = given(question.typed_instead.as_ref());
    let answer = |part: &Part| {
        let reply = words_of_the_reply(part);
        if reply.is_none() && instead.is_none() {
            return None;
        }
        let words = [
            Some(&part.question),
            reply.as_ref(),
            part.note.as_ref(),
            instead,
        ];
        let mut lines = told_part(part);
        lines.extend(instead.map(|typed| format!("    - typed instead: {}", on_one_line(typed))));
        Some(Said {
            at: question.ended_at.unwrap_or(question.at),
            session: session.to_owned(),
            about: About::Question(plain_question(&part.question)),
            words: words
                .map(|words| words.map_or("", String::as_str))
                .join(" "),
            lines,
        })
    };
    question.parts.iter().filter_map(answer).collect()
}

fn refusal_in(refused: &RefusedCall, session: &str) -> Option<Said> {
    let reason = given(refused.reason.as_ref())?;
    Some(Said {
        at: refused.at,
        session: session.to_owned(),
        about: About::Call(refused.what.clone()),
        words: format!("{} {reason}", refused.what),
        lines: vec![
            format!("  - {}", on_one_line(&refused.what)),
            format!("    - refused, saying: {}", on_one_line(reason)),
        ],
    })
}

fn said_in(recap: &Recap) -> Vec<Said> {
    let session = format!("{} ({})", recap.session, recap.app);
    let Some(exchanges) = &recap.exchanges else {
        return Vec::new();
    };
    let answers = exchanges
        .questions
        .iter()
        .flat_map(|question| answers_in(question, &session));
    let refusals = exchanges
        .refused
        .iter()
        .filter_map(|refused| refusal_in(refused, &session));
    answers.chain(refusals).collect()
}

fn told(said: &Said, again: usize) -> String {
    let again = match again {
        0 => String::new(),
        1 => String::from(", and the same once before"),
        _ => format!(", and the same {again} times before"),
    };
    let (at, session) = (minute(said.at), &said.session);
    let head = match said.about {
        About::Question(_) => format!("- answered {at} in the session {session}{again}"),
        About::Call(_) => format!("- refused {at} in the session {session}{again}"),
    };
    std::iter::once(head)
        .chain(said.lines.iter().cloned())
        .collect::<Vec<_>>()
        .join("\n")
}

impl Group {
    fn told(self) -> String {
        let mut different: Vec<(Said, usize)> = Vec::new();
        for said in self.newest_first {
            match different
                .iter_mut()
                .find(|(newer, _)| newer.lines == said.lines)
            {
                Some((_, again)) => *again += 1,
                None => different.push((said, 0)),
            }
        }
        different
            .iter()
            .map(|(said, again)| told(said, *again))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub fn past_answers(state_dir: &Path, sought: &Sought) -> anyhow::Result<Vec<String>> {
    let kept = every_kept(state_dir)?;
    let forgotten = Forgotten::read(state_dir)?;
    let mut every: Vec<Said> = kept
        .iter()
        .filter(|recap| !forgotten.has(&recap.session))
        .flat_map(said_in)
        .collect();
    every.sort_by_key(|said| Reverse(said.at));
    let mut place_of: HashMap<About, usize> = HashMap::new();
    let mut groups: Vec<Group> = Vec::new();
    for said in every {
        let matched = sought.count_in(&said.words);
        let place = *place_of.entry(said.about.clone()).or_insert(groups.len());
        if place == groups.len() {
            groups.push(Group {
                matched: 0,
                newest_first: Vec::new(),
            });
        }
        let group = &mut groups[place];
        group.matched = group.matched.max(matched);
        group.newest_first.push(said);
    }
    groups.retain(|group| group.matched > 0);
    groups.sort_by_key(|group| Reverse(group.matched));
    Ok(groups.into_iter().map(Group::told).collect())
}
