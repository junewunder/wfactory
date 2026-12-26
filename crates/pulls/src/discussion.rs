use jiff::Timestamp;
use lane::{Remark, RemarkAuthor, RemarkPlace, Remarks};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::reading::Account;

const MARK_OPENS: &str = "<!-- wf answer: ";
const MARK_CLOSES: &str = " -->";
const NAME_BEGINS: &str = "r";
const SHORTEST_NAME: usize = 4;
const LONGEST_NAME: usize = 64;
const BOT_SUFFIX: &str = "[bot]";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    Fixed,
    Answered,
    Declined,
}

impl How {
    const ALL: [How; 3] = [How::Fixed, How::Answered, How::Declined];

    pub fn word(self) -> &'static str {
        match self {
            How::Fixed => "fixed",
            How::Answered => "answered",
            How::Declined => "declined",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub how: How,
    to: String,
    text: String,
}

fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

impl Mark {
    pub fn of(how: How, to: &Remark, text: &str) -> Mark {
        let mut text = hash(text.trim());
        text.truncate(16);
        Mark {
            how,
            to: to.id.clone(),
            text,
        }
    }

    pub fn line(&self) -> String {
        format!(
            "{MARK_OPENS}{} {} {}{MARK_CLOSES}",
            self.how.word(),
            self.to,
            self.text
        )
    }

    fn at_the_start_of(body: &str) -> Option<(Mark, &str)> {
        let (mark, rest) = body.strip_prefix(MARK_OPENS)?.split_once(MARK_CLOSES)?;
        let mut words = mark.split(' ');
        let (how, to, text) = (words.next()?, words.next()?, words.next()?);
        let mark = Mark {
            how: How::ALL.into_iter().find(|known| known.word() == how)?,
            to: to.to_owned(),
            text: text.to_owned(),
        };
        Some((mark, rest.trim_start()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Who {
    login: String,
    is_an_app: bool,
}

impl Who {
    fn new(login: &str, is_an_app: bool) -> Who {
        let login = login.to_ascii_lowercase();
        match login.strip_suffix(BOT_SUFFIX) {
            Some(app) => Who {
                login: app.to_owned(),
                is_an_app: true,
            },
            None => Who { login, is_an_app },
        }
    }

    pub fn is_named(&self, login: &str) -> bool {
        *self == Who::new(login, self.is_an_app)
    }
}

impl From<&Account> for Who {
    fn from(account: &Account) -> Who {
        Who::new(&account.login, account.is_an_app())
    }
}

impl From<&RemarkAuthor> for Who {
    fn from(author: &RemarkAuthor) -> Who {
        Who::new(&author.login, author.is_an_app)
    }
}

struct Answer {
    mark: Mark,
    at: Timestamp,
    to_nth: usize,
}

pub struct Talk<'a> {
    pub place: &'a RemarkPlace,
    pub said: Vec<(&'a Remark, &'a str)>,
    pub remarks: Vec<&'a Remark>,
    answers: Vec<Answer>,
}

impl<'a> Talk<'a> {
    fn new(place: &'a RemarkPlace) -> Talk<'a> {
        Talk {
            place,
            said: Vec::new(),
            remarks: Vec::new(),
            answers: Vec::new(),
        }
    }

    fn takes(&mut self, remark: &'a Remark) {
        self.said.push((remark, &remark.text));
        self.remarks.push(remark);
    }

    pub fn is_unanswered(&self) -> bool {
        let answered = self.answers.iter().map(|answer| answer.to_nth + 1).max();
        answered.unwrap_or_default() < self.remarks.len()
    }

    pub fn was_last_called_fixed(&self) -> bool {
        self.answers
            .last()
            .is_some_and(|answer| answer.mark.how == How::Fixed)
    }

    pub fn is_open(&self) -> bool {
        match self.place.thread() {
            Some(thread) if thread.is_resolved => {
                self.was_last_called_fixed() && self.is_unanswered()
            }
            Some(_) => self.was_last_called_fixed() || self.is_unanswered(),
            None => self.is_unanswered(),
        }
    }

    pub fn is_reopened(&self) -> bool {
        self.is_open() && !self.is_unanswered()
    }

    pub fn latest(&self) -> Option<&'a Remark> {
        self.remarks.last().copied()
    }

    pub fn has_the_answer(&self, mark: &Mark) -> bool {
        self.answers.iter().any(|answer| answer.mark == *mark)
    }

    pub fn answered_last_with(&self, mark: &Mark) -> bool {
        self.answers
            .last()
            .is_some_and(|answer| answer.mark == *mark)
    }

    pub fn answered_at(&self) -> Option<Timestamp> {
        self.answers.iter().map(|answer| answer.at).max()
    }
}

pub struct Discussion<'a> {
    pub talks: Vec<Talk<'a>>,
    pub left_out: usize,
}

impl<'a> Discussion<'a> {
    pub fn of(said: &'a Remarks, us: &[Who]) -> Discussion<'a> {
        let mut talks: Vec<Talk<'a>> = Vec::new();
        let mut answers = Vec::new();
        for remark in &said.heard {
            let is_ours = remark
                .author
                .as_ref()
                .is_some_and(|author| us.contains(&Who::from(author)));
            if let Some((mark, text)) = Mark::at_the_start_of(&remark.text).filter(|_| is_ours) {
                answers.push((remark, mark, text));
                continue;
            }
            let thread = remark.place.thread();
            let same = talks.iter().position(|talk| {
                thread
                    .is_some_and(|thread| talk.place.thread().is_some_and(|of| of.id == thread.id))
            });
            match same {
                Some(same) => talks[same].takes(remark),
                None => {
                    let mut talk = Talk::new(&remark.place);
                    talk.takes(remark);
                    talks.push(talk);
                }
            }
        }
        for (remark, mark, text) in answers {
            let answered = talks.iter_mut().find_map(|talk| {
                let to_nth = talk.remarks.iter().position(|one| one.id == mark.to)?;
                Some((talk, to_nth))
            });
            if let Some((talk, to_nth)) = answered {
                let at = remark.at;
                talk.said.push((remark, text));
                talk.said.sort_by_key(|(remark, _)| remark.at);
                talk.answers.push(Answer { mark, at, to_nth });
            }
        }
        let left_out = said
            .left_out
            .iter()
            .filter(|place| !place.thread().is_some_and(|thread| thread.is_resolved))
            .count();
        Discussion { talks, left_out }
    }

    pub fn has_settled(&self, remark: &Remark) -> bool {
        self.talks
            .iter()
            .filter(|talk| !talk.is_open())
            .any(|talk| talk.remarks.iter().any(|one| one.id == remark.id))
    }

    pub fn open(&self) -> impl Iterator<Item = &Talk<'a>> {
        self.talks.iter().filter(|talk| talk.is_open())
    }

    fn remarks(&self) -> impl Iterator<Item = &'a Remark> {
        self.talks
            .iter()
            .flat_map(|talk| talk.remarks.iter().copied())
    }

    pub fn name_of(&self, remark: &Remark) -> String {
        let own = hash(&remark.id);
        let others: Vec<String> = self
            .remarks()
            .filter(|other| other.id != remark.id)
            .map(|other| hash(&other.id))
            .collect();
        let length = (SHORTEST_NAME..LONGEST_NAME)
            .find(|length| {
                !others
                    .iter()
                    .any(|other| other.starts_with(&own[..*length]))
            })
            .unwrap_or(LONGEST_NAME);
        format!("{NAME_BEGINS}{}", &own[..length])
    }

    pub fn named(&self, name: &str) -> Option<(&Talk<'a>, usize)> {
        let name = name.trim().to_ascii_lowercase();
        let name = name.strip_prefix(NAME_BEGINS)?;
        if name.len() < SHORTEST_NAME {
            return None;
        }
        let mut named = self.talks.iter().flat_map(|talk| {
            let remarks = talk.remarks.iter().enumerate();
            remarks
                .filter(|(_, remark)| hash(&remark.id).starts_with(name))
                .map(move |(nth, _)| (talk, nth))
        });
        named.next().filter(|_| named.next().is_none())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_answer_opens_as_a_comment_of_wfs_so_it_sends_no_unit_back() {
        assert!(super::MARK_OPENS.starts_with(lane::WFS_COMMENT_OPENS));
    }
}
