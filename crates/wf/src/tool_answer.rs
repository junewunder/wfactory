use std::path::PathBuf;

pub const ANSWER_LIMIT_BYTES: usize = 32 * 1024;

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
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Sent {
    pub(crate) text: String,
    pub(crate) refused: bool,
    pub(crate) left_out_bytes: Option<usize>,
}

impl Answer {
    pub(crate) fn ok(text: String) -> Answer {
        Answer {
            text,
            refused: false,
            keeps: Keeps::Beginning,
            inputs: Vec::new(),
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
        if whole <= ANSWER_LIMIT_BYTES {
            return Sent {
                text: self.text,
                refused: self.refused,
                left_out_bytes: None,
            };
        }
        let (kept, end) = match self.keeps {
            Keeps::Beginning => (
                &self.text[..self.text.floor_char_boundary(ANSWER_LIMIT_BYTES)],
                "last",
            ),
            Keeps::End => (
                &self.text[self.text.ceil_char_boundary(whole - ANSWER_LIMIT_BYTES)..],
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
                "{kept}\n\nwf left out the {end} {left_out} bytes of this answer, since a tool answers with at most {ANSWER_LIMIT_BYTES}{read_instead}."
            ),
            refused: self.refused,
            left_out_bytes: Some(left_out),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{ANSWER_LIMIT_BYTES, Answer};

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
