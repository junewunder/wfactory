use std::path::Path;

use crate::{Error, Function, OwnTests, function_file, function_named};

pub const ASKS_FOR: &str = "Implement the function";
pub const ASKS_AGAIN_FOR: &str = "Keep working on the function";
pub const DID_NOT_PASS: &str = "The last try did not pass";

pub enum Answer {
    Done { report: String },
    Cant { why: String },
}

impl Answer {
    pub fn outcome(&self) -> &'static str {
        match self {
            Answer::Done { .. } => "done",
            Answer::Cant { .. } => "cant",
        }
    }

    pub fn report(&self) -> &str {
        match self {
            Answer::Done { report } => report,
            Answer::Cant { why } => why,
        }
    }
}

struct Asked<'a> {
    name: &'a str,
    has_tried: bool,
}

fn asked(prompt: &str) -> Option<Asked<'_>> {
    let named_after = |words: &str| {
        let (_, after) = prompt.split_once(&format!("{words} `"))?;
        after.split_once('`').map(|(name, _)| name)
    };
    if let Some(name) = named_after(ASKS_AGAIN_FOR) {
        return Some(Asked {
            name,
            has_tried: true,
        });
    }
    named_after(ASKS_FOR).map(|name| Asked {
        name,
        has_tried: prompt.contains(DID_NOT_PASS),
    })
}

pub fn stand_in(prompt: &str, tree: &Path) -> Result<Answer, Error> {
    let Some(Asked { name, has_tried }) = asked(prompt) else {
        return Ok(Answer::Cant {
            why: format!(
                "This worker is a program and no model: it answers only a prompt that says \"{ASKS_FOR}\" or \"{ASKS_AGAIN_FOR}\"."
            ),
        });
    };
    let Some(function) = function_named(name) else {
        return Ok(Answer::Cant {
            why: format!(
                "This worker is a program and no model: it has no implementation of {name}."
            ),
        });
    };
    let (code, report) = if has_tried {
        function.repaired()
    } else {
        function.first_try()
    }
    .ok_or_else(|| format!("toy::Function {name} lacks a right implementation, or a wrong one marked OwnTests::Catch"))?;
    let file = function_file(name);
    std::fs::write(tree.join(&file), code).map_err(|error| format!("{file}: {error}"))?;
    Ok(Answer::Done { report })
}

impl Function {
    fn first_try(&self) -> Option<(&'static str, String)> {
        let wrong = self
            .wrong
            .iter()
            .find(|wrong| wrong.own_tests == OwnTests::Catch)?;
        let report = format!(
            "Wrote {}, wrong on purpose, for the check to catch. {}",
            self.name, wrong.mistake
        );
        Some((wrong.implementation.code, report))
    }

    fn repaired(&self) -> Option<(&'static str, String)> {
        let right = self.right.first()?;
        Some((right.code, format!("Repaired {}.", self.name)))
    }
}
