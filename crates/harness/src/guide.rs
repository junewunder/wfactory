pub mod used;

use std::path::Path;

use serde::{Serialize, Serializer};
use wf::{Cx, Gathered, Stop, Workspace};

use crate::intake::Assignment;

pub const OBSERVED: &str = "guides-called-for";
const BODY_MAX_WORDS: usize = 200;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Guide {
    pub name: &'static str,
    pub cue: &'static str,
    pub words: &'static [&'static str],
    pub paths: &'static [&'static str],
    pub body: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Moment {
    Never,
    UpFront,
    Cue,
    Edit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Placed {
    pub guide: &'static Guide,
    pub moment: Moment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guides(Vec<Placed>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalledFor {
    guide: &'static Guide,
    file: Gathered,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Offer {
    pub name: &'static str,
    pub text: String,
}

const GUIDES: &[Guide] = &[Guide {
    name: "machine-first",
    cue: "This assignment may add or change a component with states.",
    words: &[
        "state machine",
        "state machines",
        "stateful",
        "crates/machines",
        "xtask machines",
    ],
    paths: &["crates/machines/", "machines/"],
    body: "A component with states starts as a Machine, in a commit of its own.

1. Write the states, the events and the TABLE of allowed transitions in crates/machines/src/NAME.rs, implementing Machine. Test there what the table must allow and refuse.
2. Add `pub mod NAME;` on a line of its own to the machines! list in crates/machines/src/lib.rs.
3. Run `cargo xtask machines`. It writes machines/NAME.mmd. Read the diagram: a missing or wrong arrow is cheapest to fix now.
4. Commit crates/machines/ and machines/ alone. The gate refuses a commit that first changes a machine together with any other path.
5. Write the implementation in a later commit. Change state only through the machine, with `machines::step`, and log each change in the one function that makes it.

If the implementation shows that the machine is wrong, change the machine and its diagram, and commit them alone again before the code that needs them.",
}];

const _: () = assert!(
    all_stated(GUIDES),
    "a guide in GUIDES is not fit to offer: give it a name of lowercase letters, digits and dashes, a cue of one line, words that hold a letter or digit, the paths it is about, and a body of 1 to 200 words"
);

const fn all_stated(mut guides: &[Guide]) -> bool {
    while let [guide, rest @ ..] = guides {
        if !guide.is_stated() {
            return false;
        }
        guides = rest;
    }
    true
}

const fn is_name(name: &str) -> bool {
    let mut bytes = name.as_bytes();
    if !matches!(bytes, [b'a'..=b'z', ..]) {
        return false;
    }
    while let [byte, rest @ ..] = bytes {
        if !matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-') {
            return false;
        }
        bytes = rest;
    }
    true
}

const fn is_one_line(text: &str) -> bool {
    let mut bytes = text.as_bytes();
    while let [byte, rest @ ..] = bytes {
        if matches!(byte, b'\n' | b'\r') {
            return false;
        }
        bytes = rest;
    }
    !text.trim_ascii().is_empty()
}

const fn has_a_letter_or_digit(text: &str) -> bool {
    let mut bytes = text.as_bytes();
    while let [byte, rest @ ..] = bytes {
        if byte.is_ascii_alphanumeric() {
            return true;
        }
        bytes = rest;
    }
    false
}

const fn each_has_a_letter_or_digit(mut texts: &[&str]) -> bool {
    if texts.is_empty() {
        return false;
    }
    while let [text, rest @ ..] = texts {
        if !has_a_letter_or_digit(text) {
            return false;
        }
        texts = rest;
    }
    true
}

const fn count_words(text: &str) -> usize {
    let mut bytes = text.as_bytes();
    let mut count = 0;
    let mut in_word = false;
    while let [byte, rest @ ..] = bytes {
        let starts = !byte.is_ascii_whitespace();
        if starts && !in_word {
            count += 1;
        }
        in_word = starts;
        bytes = rest;
    }
    count
}

fn plain_words(text: &str) -> Vec<String> {
    text.split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

impl Guide {
    const fn is_stated(&self) -> bool {
        is_name(self.name)
            && is_one_line(self.cue)
            && each_has_a_letter_or_digit(self.words)
            && each_has_a_letter_or_digit(self.paths)
            && matches!(count_words(self.body), 1..=BODY_MAX_WORDS)
    }

    fn file_name(&self) -> String {
        format!("{}.md", self.name)
    }

    fn is_called_for_by(&self, assignment: &Assignment) -> bool {
        let written = [&assignment.title, &assignment.body]
            .into_iter()
            .chain(assignment.comments.iter().map(|comment| &comment.body));
        let wanted: Vec<Vec<String>> = self.words.iter().map(|words| plain_words(words)).collect();
        written.into_iter().any(|text| {
            let said = plain_words(text);
            wanted
                .iter()
                .any(|words| said.windows(words.len()).any(|here| here == words))
        })
    }
}

impl Guides {
    pub fn all_at(moment: Moment) -> Guides {
        Guides(
            GUIDES
                .iter()
                .map(|guide| Placed { guide, moment })
                .collect(),
        )
    }

    pub fn place(&mut self, name: &str, moment: Moment) -> Result<(), String> {
        let known = self.0.iter().map(|placed| placed.guide.name);
        let known = known.collect::<Vec<_>>().join(", ");
        match self.0.iter_mut().find(|placed| placed.guide.name == name) {
            None => Err(format!("it has no guide {name:?}; its guides: {known}")),
            Some(placed) if placed.moment != Moment::Never => Err(format!(
                "it already offers the guide {name:?}: give each guide one moment"
            )),
            Some(placed) => {
                placed.moment = moment;
                Ok(())
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Placed> {
        self.0.iter()
    }

    pub fn at(&self, moment: Moment) -> impl Iterator<Item = &'static Guide> {
        self.0
            .iter()
            .filter(move |placed| placed.moment == moment)
            .map(|placed| placed.guide)
    }

    pub fn on_edit_of(&self, file: &Path) -> impl Iterator<Item = &'static Guide> {
        self.at(Moment::Edit)
            .filter(move |guide| guide.paths.iter().any(|path| file.starts_with(path)))
    }

    pub fn given(&self) -> impl Iterator<Item = &Placed> {
        self.0
            .iter()
            .filter(|placed| placed.moment != Moment::Never)
    }

    pub fn offer_nothing(&self) -> bool {
        self.given().next().is_none()
    }

    pub fn offered(&self, called_for: &[CalledFor]) -> Vec<Offer> {
        self.0
            .iter()
            .filter_map(|Placed { guide, moment }| {
                let text = match moment {
                    Moment::Never | Moment::Edit => return None,
                    Moment::UpFront => guide.body.to_owned(),
                    Moment::Cue => {
                        let CalledFor { file, .. } =
                            called_for.iter().find(|called| called.guide == *guide)?;
                        format!(
                            "{} If so, read `{}` first.",
                            guide.cue,
                            file.relative_path().display()
                        )
                    }
                };
                Some(Offer {
                    name: guide.name,
                    text,
                })
            })
            .collect()
    }

    pub fn called_for_with<E>(
        &self,
        file: impl Fn(&str) -> Result<Gathered, E>,
    ) -> Result<Vec<CalledFor>, E> {
        self.at(Moment::Cue)
            .map(|guide| {
                let file = file(&guide.file_name())?;
                Ok(CalledFor { guide, file })
            })
            .collect()
    }

    pub fn gather_called_for(
        &self,
        cx: &mut Cx<'_>,
        workspace: &Workspace,
        issue: &Gathered,
    ) -> Result<Vec<CalledFor>, Stop> {
        let cued: Vec<&'static Guide> = self.at(Moment::Cue).collect();
        if cued.is_empty() {
            return Ok(Vec::new());
        }
        let names: Vec<String> = cx.observe(workspace, OBSERVED, |tree| {
            let assignment = Assignment::read(&tree.path.join(issue.relative_path()))?;
            Ok::<_, String>(
                cued.iter()
                    .filter(|guide| guide.is_called_for_by(&assignment))
                    .map(|guide| guide.name.to_owned())
                    .collect(),
            )
        })?;
        cued.into_iter()
            .filter(|guide| names.iter().any(|name| name == guide.name))
            .map(|guide| {
                let file = cx.gather(workspace, &guide.file_name(), |_| {
                    Ok::<_, String>(guide.body.to_owned())
                })?;
                Ok(CalledFor { guide, file })
            })
            .collect()
    }
}

impl Serialize for Guides {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.given())
    }
}

#[cfg(test)]
pub(crate) mod tests;
