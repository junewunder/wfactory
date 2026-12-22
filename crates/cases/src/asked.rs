use anyhow::ensure;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use tracker::{AskedBy, QuestionId, QuestionOption};

pub(crate) const NO_RECORDED_ANSWER: &str =
    "the case has no recorded answer: a table recorded_answer in its file would hold one";
pub(crate) const ANSWERED_ONCE: &str =
    "the case's recorded answer is given once, and an earlier question had it";
pub(crate) const NO_LONGER_WAITING: &str = "its unit had used up its waits when it asked, and stopped without waiting, so no answer could be given";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedAnswer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<String>,
    pub note: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Question {
    pub(crate) id: QuestionId,
    pub(crate) asked_by: Option<AskedBy>,
    pub(crate) resolution: Option<IgnoredAny>,
    pub(crate) title: String,
    pub(crate) detail: String,
    pub(crate) options: Vec<QuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Answer(RecordedAnswer),
    Unanswered(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    pub question: String,
    pub detail: String,
    pub options: Vec<QuestionOption>,
    pub changed_paths: Vec<String>,
    #[serde(flatten)]
    pub reply: Reply,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Answered {
    pub(crate) question: QuestionId,
    pub(crate) answer: RecordedAnswer,
    pub(crate) asked: Asked,
}

impl Question {
    pub(crate) fn left_open_by(&self, asker: AskedBy) -> bool {
        self.resolution.is_none() && self.asked_by == Some(asker)
    }

    pub(crate) fn replied(self, changed_paths: &[String], reply: &Reply) -> Asked {
        Asked {
            question: self.title,
            detail: self.detail,
            options: self.options,
            changed_paths: changed_paths.to_vec(),
            reply: reply.clone(),
        }
    }
}

impl Asked {
    pub fn unanswered(&self) -> Option<&str> {
        match &self.reply {
            Reply::Answer(_) => None,
            Reply::Unanswered(why) => Some(why),
        }
    }
}

impl RecordedAnswer {
    pub(crate) fn refuse_blank(&self) -> anyhow::Result<()> {
        ensure!(
            !self.note.trim().is_empty(),
            "its recorded_answer has an empty note: write what the owner said"
        );
        Ok(())
    }

    fn fitting(&self, question: &Question) -> Result<RecordedAnswer, String> {
        let note = self.note.clone();
        if question.options.is_empty() {
            return Ok(RecordedAnswer { option: None, note });
        }
        let keys: Vec<&str> = question
            .options
            .iter()
            .map(|option| option.key.as_str())
            .collect();
        let offered = keys.join(", ");
        match &self.option {
            Some(key) if keys.contains(&key.as_str()) => Ok(RecordedAnswer {
                option: Some(key.clone()),
                note,
            }),
            Some(key) => Err(format!(
                "the case's recorded answer chooses {key:?}, and the question offers {offered}"
            )),
            None => Err(format!(
                "the case's recorded answer chooses no option, and the question offers {offered}"
            )),
        }
    }
}

#[derive(Debug)]
pub(crate) enum Recorded<'a> {
    Nothing,
    Ready(&'a RecordedAnswer),
    Given,
}

impl<'a> Recorded<'a> {
    pub(crate) fn of(
        answer: Option<&'a RecordedAnswer>,
        answered: Option<&Answered>,
    ) -> Recorded<'a> {
        match (answered, answer) {
            (Some(_), _) => Recorded::Given,
            (None, Some(answer)) => Recorded::Ready(answer),
            (None, None) => Recorded::Nothing,
        }
    }

    pub(crate) fn reply_to(&self, questions: &[Question]) -> Reply {
        let fits = match (self, questions) {
            (Recorded::Nothing, _) => Err(NO_RECORDED_ANSWER.to_owned()),
            (Recorded::Given, _) => Err(ANSWERED_ONCE.to_owned()),
            (Recorded::Ready(answer), [only]) => answer.fitting(only),
            (Recorded::Ready(_), several) => Err(format!(
                "one session asked {} questions, and the case's recorded answer is for one",
                several.len()
            )),
        };
        fits.map_or_else(Reply::Unanswered, Reply::Answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(keys: &[&str]) -> Question {
        Question {
            id: QuestionId(4),
            asked_by: None,
            resolution: None,
            title: String::from("Greet whom?"),
            detail: String::new(),
            options: keys
                .iter()
                .map(|key| QuestionOption {
                    key: (*key).to_owned(),
                    label: String::from("made up"),
                    changes: String::from("made up"),
                })
                .collect(),
        }
    }

    fn answer(option: Option<&str>) -> RecordedAnswer {
        RecordedAnswer {
            option: option.map(String::from),
            note: String::from("everyone"),
        }
    }

    #[test]
    fn the_recorded_option_is_chosen_only_where_the_question_offers_it() {
        let world = answer(Some("world"));
        let bare = answer(None);
        let offers = [question(&["reader", "world"])];
        let open = [question(&[])];
        assert_eq!(
            Recorded::Ready(&world).reply_to(&offers),
            Reply::Answer(world.clone())
        );
        assert_eq!(
            Recorded::Ready(&world).reply_to(&open),
            Reply::Answer(bare.clone())
        );
        let elsewhere = [question(&["all", "none"])];
        for (recorded, asked) in [(&world, &elsewhere), (&bare, &offers)] {
            let reply = Recorded::Ready(recorded).reply_to(asked);
            assert!(
                matches!(&reply, Reply::Unanswered(why) if why.contains("the question offers")),
                "{reply:?}"
            );
        }
    }

    #[test]
    fn two_questions_at_once_take_no_answer() {
        let bare = answer(None);
        let reply = Recorded::Ready(&bare).reply_to(&[question(&[]), question(&[])]);
        assert!(
            matches!(&reply, Reply::Unanswered(why) if why.contains("asked 2 questions")),
            "{reply:?}"
        );
    }

    #[test]
    fn a_recorded_answer_says_something() {
        assert!(answer(None).refuse_blank().is_ok());
        let blank = RecordedAnswer {
            option: Some(String::from("world")),
            note: String::from(" \n"),
        };
        assert!(blank.refuse_blank().is_err());
    }
}
