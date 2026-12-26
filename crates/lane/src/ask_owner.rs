use jiff::{SignedDuration, Timestamp};
use rusqlite::{OptionalExtension, params};
use store::{Change, Store};
use tracker::{AskedBy, NewQuestion, Question, QuestionOption, Standing, Stands, UnitId};

use crate::Error;
use crate::session::Ask;
use crate::submit::Submitter;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerQuestion {
    pub question: String,
    pub detail: String,
    pub options: Vec<QuestionOption>,
    pub default: Option<String>,
    pub default_after: Option<SignedDuration>,
}

pub const NEEDS_WITHOUT_WORDS: &str = "What should this unit do next?";

impl OwnerQuestion {
    pub fn of_report(report: &str) -> OwnerQuestion {
        let mut lines = report.trim().lines();
        let title = lines.next().map(str::trim).unwrap_or_default();
        let rest = lines.collect::<Vec<_>>().join("\n");
        OwnerQuestion {
            question: match title {
                "" => String::from(NEEDS_WITHOUT_WORDS),
                title => title.to_owned(),
            },
            detail: rest.trim().to_owned(),
            options: Vec::new(),
            default: None,
            default_after: None,
        }
    }
}

pub(crate) fn open_step(
    change: &Change<'_>,
    unit: UnitId,
    attempt: u32,
    effect: i64,
) -> Result<Submitter, Error> {
    crate::tools::fence_step(change.sql(), unit, attempt)?;
    let open: Option<String> = change
        .sql()
        .query_row(
            "SELECT kind FROM effect WHERE id = ?1 AND unit = ?2 AND attempt = ?3 AND kind IN ('session', 'review') AND result IS NULL",
            params![effect, unit.0, attempt],
            |row| row.get(0),
        )
        .optional()?;
    open.as_deref()
        .and_then(Submitter::of_kind)
        .ok_or(Error::MovedOn)
}

pub(crate) fn ask_in(
    change: &Change<'_>,
    unit: UnitId,
    attempt: u32,
    effect: i64,
    asked: &OwnerQuestion,
    now: Timestamp,
) -> Result<tracker::Asked, Error> {
    let new = NewQuestion {
        title: &asked.question,
        detail: &asked.detail,
        options: &asked.options,
        default: asked.default.as_deref(),
        default_after: asked.default_after,
        asked_by: Some(AskedBy { unit, attempt }),
        ..NewQuestion::default()
    };
    Ok(tracker::ask_in_session(change.sql(), effect, &new, now)?)
}

pub(crate) fn log_asked(unit: UnitId, attempt: u32, effect: i64, asked: &tracker::Asked) {
    if let tracker::Asked::New(question) = asked {
        tracker::log_question_added(question, &[]);
    }
    tracker::log_time_changed_by_asker(asked);
    tracing::info!(
        name: "session.asked",
        unit = unit.0,
        attempt,
        effect,
        question = asked.question().id.0,
        already_open = matches!(asked, tracker::Asked::AlreadyOpen { .. }),
        "session.asked"
    );
}

pub fn ask_owner(
    store: &mut Store,
    unit: UnitId,
    attempt: u32,
    effect: i64,
    asked: &OwnerQuestion,
    now: Timestamp,
) -> Result<tracker::Asked, Error> {
    let change = store.change()?;
    if open_step(&change, unit, attempt, effect)? != Submitter::Session {
        return Err(Error::ReviewDoesNotAsk);
    }
    let found = ask_in(&change, unit, attempt, effect, asked, now)?;
    change.commit()?;
    log_asked(unit, attempt, effect, &found);
    Ok(found)
}

pub fn past_answers(store: &Store, words: &str) -> Result<Vec<Question>, Error> {
    Ok(tracker::past_answers(store.sql()?, words)?)
}

pub const ANSWERS_HEARD: &str = "You asked the owner, and the owner has answered. The work tree is as the last session left it: carry on from there with these answers.";

pub const SETTLED_WITHOUT_THE_OWNER: &str = "You asked the owner, and nobody answered all of it in the time set, so the factory took the default where it says so. That is no decision of the owner's. The work tree is as the last session left it: carry on from there.";

pub fn answer_in_words(heard: &Standing) -> String {
    let what = match &heard.stands {
        Stands::Answered {
            github: Some(reply),
            option,
            note,
        } => {
            let choice = option.as_ref().map_or_else(
                || "answered".to_owned(),
                |option| {
                    format!(
                        "chose {} ({}), which changes this: {}",
                        option.key,
                        option.label,
                        option.changes.trim_end_matches('.')
                    )
                },
            );
            format!(
                "{} {choice} on GitHub ({}). Note: {note}",
                reply.login, reply.url
            )
        }
        Stands::Answered {
            github: None,
            option: Some(option),
            note,
        } => format!(
            "the owner chose {} ({}), which changes this: {}. The owner's note: {note}",
            option.key,
            option.label,
            option.changes.trim_end_matches('.')
        ),
        Stands::Answered {
            option: None, note, ..
        } => format!("the owner answered: {note}"),
        Stands::Withdrawn { note } => {
            format!("the owner withdrew it, so decide for yourself: {note}")
        }
        Stands::Defaulted {
            option: Some(option),
            note,
        } => format!(
            "not answered by the owner, default {} ({}) taken, which changes this: {}. {note}",
            option.key,
            option.label,
            option.changes.trim_end_matches('.')
        ),
        other => other.to_string(),
    };
    format!("- {} {:?}: {what}", heard.on, heard.title)
}

pub fn with_answers(ask: &Ask, heard: &[Standing]) -> Ask {
    if heard.is_empty() {
        return ask.clone();
    }
    let lines: Vec<String> = heard.iter().map(answer_in_words).collect();
    let by_default = |heard: &Standing| matches!(heard.stands, Stands::Defaulted { .. });
    let opens = if heard.iter().any(by_default) {
        SETTLED_WITHOUT_THE_OWNER
    } else {
        ANSWERS_HEARD
    };
    Ask {
        prompt: format!("{}\n\n---\n{opens}\n{}", ask.prompt, lines.join("\n")),
        continues: None,
        ..ask.clone()
    }
}

#[cfg(test)]
mod tests {
    use tracker::{On, QuestionRef, Standing, Stands};

    use super::{NEEDS_WITHOUT_WORDS, OwnerQuestion, answer_in_words, with_answers};

    #[test]
    fn a_report_becomes_a_question_titled_by_its_first_line() {
        let asked = OwnerQuestion::of_report("  Which API?\n\nThe docs name two.\n");
        assert_eq!(asked.question, "Which API?");
        assert_eq!(asked.detail, "The docs name two.");
        assert!(asked.options.is_empty());
        assert_eq!(
            OwnerQuestion::of_report(" \n").question,
            NEEDS_WITHOUT_WORDS
        );
    }

    #[test]
    fn a_withdrawn_question_tells_the_session_to_decide_and_an_answered_one_starts_cold() {
        let heard = Standing {
            on: On::Question(QuestionRef::Id(tracker::QuestionId(4))),
            title: String::from("Which locale?"),
            stands: Stands::Withdrawn {
                note: String::from("either is fine"),
            },
        };
        assert_eq!(
            answer_in_words(&heard),
            "- q:4 \"Which locale?\": the owner withdrew it, so decide for yourself: either is fine"
        );
        let ask = crate::session::Ask {
            prompt: String::from("Fix it."),
            time_limit: jiff::SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: Vec::new(),
            may_start: Vec::new(),
            may_prove: Vec::new(),
            read_first: Vec::new(),
            worker: None,
            continues: Some(crate::session::SessionRef::of(String::from("earlier"))),
            silent_after: None,
            asks_once_for: Vec::new(),
        };
        assert!(with_answers(&ask, &[]).continues.is_some());
        let answered = with_answers(&ask, &[heard]);
        assert_eq!(answered.continues, None);
        assert!(answered.prompt.starts_with("Fix it.\n\n---\n"));
    }

    #[test]
    fn a_title_matches_whatever_its_case_spacing_and_closing_mark() {
        assert!(tracker::same_question("Which API ?", "which  api"));
        assert!(!tracker::same_question("Which API?", "Which APIs?"));
    }
}
