use std::collections::BTreeMap;
use std::path::{Component, Path};

use anyhow::{bail, ensure};
use lane::SESSION_STEP;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::Step;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub name: String,
    pub gathers: usize,
    pub kept: Option<Kept>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Kept {
    pub gather: usize,
    pub bytes: usize,
}

pub(super) struct Gathers {
    before_the_first_session: Vec<Gather>,
    later: Vec<Gather>,
    sizes_the_first_session_was_told: Option<Vec<Told>>,
}

struct Gather {
    name: String,
    content: String,
}

#[derive(Deserialize)]
struct GatherInput {
    name: String,
}

#[derive(Deserialize)]
#[serde(tag = "gathered", rename_all = "snake_case")]
enum GatherResult {
    Content { content: String },
    Failed { why: String },
}

struct Told {
    name: String,
    bytes: usize,
}

impl Told {
    fn each_text_with_a_size_in(session: &Step) -> anyhow::Result<Vec<Told>> {
        let input: Map<String, Value> = session.input()?;
        let listed = input.get("read_first").and_then(Value::as_array);
        Ok(listed
            .into_iter()
            .flatten()
            .filter(|listed| listed.get("picture_beside").is_none())
            .filter_map(|listed| {
                Some(Told {
                    name: listed.get("name")?.as_str()?.to_owned(),
                    bytes: usize::try_from(listed.get("bytes")?.as_u64()?).ok()?,
                })
            })
            .collect())
    }
}

impl Choice {
    pub fn in_words(&self) -> String {
        let Choice {
            name,
            gathers,
            kept,
        } = self;
        match kept {
            Some(Kept { gather, bytes }) => format!(
                "{name} was gathered {gathers} times, and the case keeps gather {gather} ({bytes} bytes)"
            ),
            None if *gathers == 1 => format!(
                "{name} was gathered only after the first session began, so the case leaves it out"
            ),
            None => format!(
                "{name} was gathered {gathers} times, only after the first session began, so the case leaves it out"
            ),
        }
    }
}

impl Gathers {
    pub(super) fn of(steps: &[Step]) -> anyhow::Result<Gathers> {
        let first_session = steps.iter().find(|step| step.kind == SESSION_STEP);
        let mut gathers = Gathers {
            before_the_first_session: Vec::new(),
            later: Vec::new(),
            sizes_the_first_session_was_told: first_session
                .map(Told::each_text_with_a_size_in)
                .transpose()?,
        };
        for step in steps.iter().filter(|step| step.kind == "gather") {
            let GatherInput { name } = step.input()?;
            ensure!(
                is_one_file_name(&name),
                "the journal names a gathered file {name:?}, which is not one file name"
            );
            let is_later = first_session.is_some_and(|session| step.seq > session.seq);
            match step.result()? {
                Some(GatherResult::Content { content }) => {
                    let gather = Gather { name, content };
                    match is_later {
                        true => gathers.later.push(gather),
                        false => gathers.before_the_first_session.push(gather),
                    }
                }
                _ if is_later => (),
                Some(GatherResult::Failed { why }) => {
                    bail!("the attempt could not gather {name}: {why}")
                }
                None => bail!("the attempt never finished gathering {name}"),
            }
        }
        Ok(gathers)
    }

    pub(super) fn given_to_the_first_session(&self) -> anyhow::Result<BTreeMap<String, String>> {
        let Some(told) = &self.sizes_the_first_session_was_told else {
            return same_each_time(&self.before_the_first_session).map_err(|name| {
                anyhow::anyhow!(
                    "the attempt gathered {name} more than once with different content, and the journal holds no session step of the attempt, so the content its first session was given cannot be told: choose an attempt that had a session"
                )
            });
        };
        let files: BTreeMap<String, String> = self
            .before_the_first_session
            .iter()
            .map(|Gather { name, content }| (name.clone(), content.clone()))
            .collect();
        for Told { name, bytes } in told {
            let held = files.get(name).map(String::len);
            ensure!(
                held == Some(*bytes),
                "the attempt's first session was told {name} has {bytes} bytes, and {}, so the content that session was given cannot be told: choose another attempt",
                match held {
                    Some(held) => format!("the last gather of it before that session has {held}"),
                    None => String::from("the journal holds no gather of it before that session"),
                }
            );
        }
        Ok(files)
    }

    pub(super) fn whole_attempt(&self) -> Option<BTreeMap<String, String>> {
        same_each_time(self.before_the_first_session.iter().chain(&self.later)).ok()
    }

    pub(super) fn choices(&self) -> Vec<Choice> {
        let mut choices: BTreeMap<&str, Choice> = BTreeMap::new();
        let before = self.before_the_first_session.iter().map(|it| (it, true));
        let later = self.later.iter().map(|it| (it, false));
        for (Gather { name, content }, is_given) in before.chain(later) {
            let choice = choices.entry(name).or_insert_with(|| Choice {
                name: name.clone(),
                gathers: 0,
                kept: None,
            });
            choice.gathers += 1;
            if is_given {
                choice.kept = Some(Kept {
                    gather: choice.gathers,
                    bytes: content.len(),
                });
            }
        }
        choices
            .into_values()
            .filter(|choice| choice.gathers > 1 || choice.kept.is_none())
            .collect()
    }
}

fn same_each_time<'a>(
    gathers: impl IntoIterator<Item = &'a Gather>,
) -> Result<BTreeMap<String, String>, &'a str> {
    let mut files = BTreeMap::new();
    for Gather { name, content } in gathers {
        if files
            .insert(name.clone(), content.clone())
            .is_some_and(|earlier| earlier != *content)
        {
            return Err(name);
        }
    }
    Ok(files)
}

fn is_one_file_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(only)) if only == name)
        && components.next().is_none()
}
