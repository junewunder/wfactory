#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerPart {
    Own(String),
    Outside { source: String, text: String },
}

#[doc = "What a session's tool answers with, in parts: the tool's own words, and text that someone else wrote.

wf puts a frame around each outside text. It says where the text is from and that it is data, and a mark that is new in each answer opens and closes it. The frame warns the session and prevents nothing: a session can still follow what the text says. wf neither judges nor filters the text, and only shows its control codes escaped."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolAnswer {
    parts: Vec<AnswerPart>,
}

impl ToolAnswer {
    pub fn new() -> ToolAnswer {
        ToolAnswer::default()
    }

    #[must_use]
    pub fn own(mut self, words: impl Into<String>) -> ToolAnswer {
        self.parts.push(AnswerPart::Own(words.into()));
        self
    }

    #[must_use]
    pub fn outside(mut self, source: impl Into<String>, text: impl Into<String>) -> ToolAnswer {
        self.parts.push(AnswerPart::Outside {
            source: source.into(),
            text: text.into(),
        });
        self
    }

    pub fn parts(&self) -> &[AnswerPart] {
        &self.parts
    }
}

impl From<String> for ToolAnswer {
    fn from(words: String) -> ToolAnswer {
        ToolAnswer::new().own(words)
    }
}
