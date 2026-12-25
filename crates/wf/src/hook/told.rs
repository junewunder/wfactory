use serde_json::{Value, json};

use super::Moment;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Heard {
    pub for_agent: Vec<String>,
    pub for_person: Vec<String>,
    pub refusals: Vec<String>,
    pub asks: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum Untold {
    ForAgent,
    ForPerson,
    Refusal,
}

#[derive(Debug, Default, PartialEq)]
pub struct Told {
    pub shown_first: Vec<Value>,
    pub reply: Option<Value>,
    pub untold: Vec<Untold>,
}

impl Told {
    pub fn all_in(reply: Option<Value>) -> Told {
        Told {
            reply,
            ..Told::default()
        }
    }

    pub fn lines(&self) -> Vec<Value> {
        self.shown_first
            .iter()
            .chain(&self.reply)
            .cloned()
            .collect()
    }
}

impl Heard {
    pub fn why_refused(&self, moment: &Moment) -> Option<String> {
        if self.refusals.is_empty() {
            return None;
        }
        let beside: &[String] = match moment {
            Moment::BeforeTool(_) => &self.for_agent,
            _ => &[],
        };
        Some([&self.refusals, beside].concat().join("\n\n"))
    }

    pub fn told_after_the_call(&self) -> Option<Value> {
        let texts = [self.refusals.as_slice(), &self.for_agent].concat();
        (!texts.is_empty()).then(|| json!(texts.join("\n\n")))
    }

    pub fn lines_for_the_person(&self) -> Option<Value> {
        (!self.for_person.is_empty()).then(|| json!(self.for_person.join("\n")))
    }

    pub fn untold(&self, cannot_be_told: &[Untold]) -> Vec<Untold> {
        cannot_be_told
            .iter()
            .copied()
            .filter(|what| {
                !match what {
                    Untold::ForAgent => &self.for_agent,
                    Untold::ForPerson => &self.for_person,
                    Untold::Refusal => &self.refusals,
                }
                .is_empty()
            })
            .collect()
    }
}
