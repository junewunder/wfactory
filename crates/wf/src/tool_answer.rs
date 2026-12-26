use std::path::PathBuf;

use crate::mcp::FailedRun;
use crate::report::cut;

pub const ANSWER_LIMIT_BYTES: usize = 32 * 1024;
pub(crate) const WHY_REFUSED_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keeps {
    Beginning,
    End,
}

#[derive(Debug)]
struct InputEnd {
    path: PathBuf,
    ends_at: usize,
}

#[derive(Debug)]
pub(crate) struct Answer {
    text: String,
    refused: bool,
    keeps: Keeps,
    inputs: Vec<InputEnd>,
    failed: Option<Box<(PathBuf, Vec<FailedRun>)>>,
    ends_with: Option<Box<str>>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Sent {
    pub(crate) text: String,
    pub(crate) refused: bool,
    pub(crate) left_out_bytes: Option<usize>,
}

impl Sent {
    pub(crate) fn why_refused(&self) -> Option<String> {
        let first = self
            .text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .filter(|_| self.refused)?;
        let hidden = lane::to_hide_in_the_log().hide_in_a_reason(first);
        Some(cut(&hidden, WHY_REFUSED_CHARS))
    }
}

impl Answer {
    pub(crate) fn ok(text: String) -> Answer {
        Answer {
            text,
            refused: false,
            keeps: Keeps::Beginning,
            inputs: Vec::new(),
            failed: None,
            ends_with: None,
        }
    }

    pub(crate) fn refused(text: String) -> Answer {
        Answer {
            refused: true,
            ..Answer::ok(text)
        }
    }

    pub(crate) fn log(text: String) -> Answer {
        Answer {
            keeps: Keeps::End,
            ..Answer::ok(text)
        }
    }

    pub(crate) fn with_failed(
        self,
        checkout: PathBuf,
        runs: impl IntoIterator<Item = FailedRun>,
    ) -> Answer {
        let runs: Vec<FailedRun> = runs.into_iter().collect();
        Answer {
            failed: (!runs.is_empty()).then(|| Box::new((checkout, runs))),
            ..self
        }
    }

    pub(crate) fn failed(&self) -> Option<&(PathBuf, Vec<FailedRun>)> {
        self.failed.as_deref()
    }

    pub(crate) fn ending_with(self, text: Option<String>) -> Answer {
        Answer {
            ends_with: text.map(String::into_boxed_str),
            ..self
        }
    }

    pub(crate) fn push_input(&mut self, heading: &str, content: &str, path: PathBuf) {
        self.text.push_str(&format!("# {heading}\n\n{content}"));
        self.inputs.push(InputEnd {
            path,
            ends_at: self.text.len(),
        });
        self.text.push('\n');
    }

    pub(crate) fn within_limit(self) -> Sent {
        let whole = self.text.len();
        let ending = self
            .ends_with
            .map(|text| format!("\n\n{text}"))
            .unwrap_or_default();
        let room = ANSWER_LIMIT_BYTES.saturating_sub(ending.len());
        if whole <= room {
            return Sent {
                text: self.text + &ending,
                refused: self.refused,
                left_out_bytes: None,
            };
        }
        let (kept, end) = match self.keeps {
            Keeps::Beginning => (&self.text[..self.text.floor_char_boundary(room)], "last"),
            Keeps::End => (
                &self.text[self.text.ceil_char_boundary(whole - room)..],
                "first",
            ),
        };
        let left_out = whole - kept.len();
        let cut: Vec<String> = self
            .inputs
            .iter()
            .filter(|input| input.ends_at > kept.len())
            .map(|input| input.path.display().to_string())
            .collect();
        let read_instead = match cut.as_slice() {
            [] => String::new(),
            cut => format!("; read what was cut in {}", cut.join(", ")),
        };
        Sent {
            text: format!(
                "{kept}\n\nwf left out the {end} {left_out} bytes of this answer, since a tool answers with at most {ANSWER_LIMIT_BYTES}{read_instead}.{ending}"
            ),
            refused: self.refused,
            left_out_bytes: Some(left_out),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{ANSWER_LIMIT_BYTES, Answer, WHY_REFUSED_CHARS};

    #[test]
    fn a_refusal_keeps_its_first_line_cut_to_the_limit_and_an_answer_keeps_nothing() {
        let why = |answer: Answer| answer.within_limit().why_refused();
        let refused = |text: &str| why(Answer::refused(text.to_owned()));
        assert_eq!(
            refused("\n  no job 7  \nsecond line\n"),
            Some(String::from("no job 7"))
        );
        let long = "é".repeat(ANSWER_LIMIT_BYTES);
        let kept = refused(&format!("{long}\nsecond line")).unwrap();
        assert_eq!(kept.chars().count(), WHY_REFUSED_CHARS);
        assert!(kept.ends_with("é…"), "{kept}");
        assert_eq!(refused(" \n"), None);
        assert_eq!(why(Answer::ok(String::from("what was asked for"))), None);
    }

    #[test]
    fn an_answer_of_exactly_the_limit_is_sent_whole_and_one_byte_more_is_cut() {
        let whole = "x".repeat(ANSWER_LIMIT_BYTES);
        let sent = Answer::ok(whole.clone()).within_limit();
        assert_eq!((sent.text, sent.left_out_bytes), (whole.clone(), None));
        let sent = Answer::refused(format!("{whole}y")).within_limit();
        assert!(sent.refused);
        assert_eq!(sent.left_out_bytes, Some(1));
        assert_eq!(
            sent.text,
            format!(
                "{whole}\n\nwf left out the last 1 bytes of this answer, since a tool answers with at most 32768."
            )
        );
    }

    #[test]
    fn what_an_answer_ends_with_stays_whole_and_the_rest_gives_way() {
        let guide = "Mind the lamp.";
        let ends = |answer: Answer| answer.ending_with(Some(guide.to_owned())).within_limit();
        let sent = ends(Answer::ok(String::from("It failed.")));
        assert_eq!(sent.text, format!("It failed.\n\n{guide}"));
        assert_eq!(sent.left_out_bytes, None);
        let room = ANSWER_LIMIT_BYTES - guide.len() - 2;
        let sent = ends(Answer::ok("x".repeat(room)));
        assert_eq!(
            (sent.text.len(), sent.left_out_bytes),
            (ANSWER_LIMIT_BYTES, None)
        );
        for answer in [Answer::ok, Answer::log] {
            let sent = ends(answer("x".repeat(ANSWER_LIMIT_BYTES)));
            assert_eq!(sent.left_out_bytes, Some(guide.len() + 2));
            assert_eq!(sent.text.matches('x').count(), room);
            assert!(sent.text.ends_with(&format!("32768.\n\n{guide}")));
        }
    }

    #[test]
    fn a_log_cut_inside_a_character_keeps_its_end_from_the_next_one() {
        let log = format!("é{}", "x".repeat(ANSWER_LIMIT_BYTES - 1));
        let sent = Answer::log(log).within_limit();
        assert_eq!(sent.left_out_bytes, Some(2));
        assert!(sent.text.starts_with("xxx"));
        assert!(sent.text.contains("x\n\nwf left out the first 2 bytes"));
    }

    #[test]
    fn only_the_inputs_that_lost_text_are_named() {
        let mut answer = Answer::ok(String::new());
        for (name, bytes) in [("whole", 10), ("cut", ANSWER_LIMIT_BYTES), ("missing", 10)] {
            answer.push_input(
                name,
                &"x".repeat(bytes),
                PathBuf::from(format!("/tree/{name}")),
            );
        }
        let sent = answer.within_limit();
        assert!(
            sent.text
                .ends_with("; read what was cut in /tree/cut, /tree/missing."),
            "{}",
            &sent.text[ANSWER_LIMIT_BYTES..]
        );
    }
}
