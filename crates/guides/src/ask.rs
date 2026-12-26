use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use secrets::Secrets;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wf::hook::{Ended, Event, Moment};
use wf::{ANSWER_LIMIT_BYTES, Checkout, SessionTool, ToolFn};

use crate::checkout::{self, in_checkout};
use crate::cues::paths;
use crate::examples::without_marks;
use crate::guide::Guide;
use crate::passages::{Passage, sections};
use crate::ranking::Question;

const TOOL: &str = "ask_guides";
const MOST_PASSAGES: usize = 3;
const BETWEEN: &str = "\n\n---\n\n";
const NOT_FOUND: &str = "guide.not_found";

pub trait Docs {
    const FILES: &'static [&'static str];
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    question: String,
}

#[derive(Debug, Serialize)]
pub struct Missing {
    pub question: String,
    pub asked: usize,
}

struct Searched {
    passages: Vec<Passage>,
    files: Vec<PathBuf>,
}

pub fn tool<D: Docs>() -> SessionTool {
    SessionTool {
        name: TOOL.to_owned(),
        description: format!(
            "Ask how something in this repository works, or why, before you search its docs. Answers with at most {MOST_PASSAGES} passages of its guides and docs, best match first."
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "question": {
                    "type": "string",
                    "description": "The question, with the rarest words you know for its subject"
                }
            },
            "required": ["question"],
            "additionalProperties": false,
        }),
        call: ToolFn::Anywhere(answer::<D>),
    }
}

fn answer<D: Docs>(checkout: &Checkout<'_>, arguments: &Value) -> Result<String, String> {
    let asked = Asked::deserialize(arguments).map_err(|error| error.to_string())?;
    let question = Question::read(&asked.question).ok_or_else(|| {
        String::from("question holds no word that names a subject: say what it is about")
    })?;
    let searched = Searched::in_checkout(checkout.root, D::FILES)
        .map_err(|error| format!("cannot search the guides and docs: {error:#}"))?;
    let (mut best, weights) = question.best(&searched.passages);
    if best.is_empty() {
        log_not_found(checkout.state_dir, &asked.question);
        return Ok(searched.found_nothing());
    }
    best.truncate(MOST_PASSAGES);
    let room = ANSWER_LIMIT_BYTES - BETWEEN.len() * (best.len() - 1);
    let sizes = best.iter().map(|passage| passage.whole().len());
    let most = most_for_each(room, sizes.collect());
    let shown: Vec<String> = best
        .iter()
        .map(|passage| passage.within(most, |text| weights.of(text)))
        .collect();
    Ok(shown.join(BETWEEN))
}

fn most_for_each(mut room: usize, mut sizes: Vec<usize>) -> usize {
    sizes.sort_unstable();
    let mut most = room;
    for (size, still_to_place) in sizes.iter().zip((1..=sizes.len()).rev()) {
        most = room / still_to_place;
        room -= most.min(*size);
    }
    most
}

impl Searched {
    fn in_checkout(root: &Path, docs: &[&str]) -> anyhow::Result<Searched> {
        let guides = in_checkout(root)?.guides;
        let tree = checkout::tree_around(root)?;
        let mut searched = Searched {
            passages: guides.iter().map(Passage::of_guide).collect(),
            files: guides
                .iter()
                .map(|guide| guide.file().to_path_buf())
                .collect(),
        };
        for file in paths::that_match_one_of(docs, checkout::files_in(&tree)?)? {
            if checkout::is_a_guides_file(&file) {
                continue;
            }
            let text = std::fs::read(tree.folder().join(&file))
                .with_context(|| format!("cannot read {}", file.display()))?;
            let text = without_marks(&String::from_utf8_lossy(&text));
            searched.passages.extend(sections(&file, &text));
            searched.files.push(file);
        }
        Ok(searched)
    }

    fn found_nothing(&self) -> String {
        if self.files.is_empty() {
            return String::from(
                "Nothing was found: this checkout has no guide and none of the docs its factory names.",
            );
        }
        let files: Vec<String> = self
            .files
            .iter()
            .map(|file| file.display().to_string())
            .collect();
        format!(
            "Nothing was found: no word of the question that names a subject is in {}. Other words for it may still find something.",
            files.join(", ")
        )
    }
}

fn log_not_found(state_dir: &Path, question: &str) {
    let ids = lane::SessionIds::of(|name| std::env::var(name).ok());
    let is_forgotten = [ids.session, ids.thread]
        .iter()
        .flatten()
        .any(|id| lane::forgotten_on_request(state_dir, id).is_some());
    if is_forgotten {
        return;
    }
    let question =
        Secrets::default().hide(&question.split_whitespace().collect::<Vec<_>>().join(" "));
    tracing::info!(name: NOT_FOUND, question, "guide.not_found");
}

pub fn missing(state_dir: &Path, guides: &[Guide]) -> anyhow::Result<Vec<Missing>> {
    let log = wf::log_path(state_dir);
    if !log.try_exists()? {
        return Ok(Vec::new());
    }
    let rows = logdb::Reader::open(&log, None)?.events(&logdb::Filter {
        name: Some(NOT_FOUND.to_owned()),
        limit: u32::MAX,
        ..logdb::Filter::default()
    })?;
    let mut asked: BTreeMap<String, usize> = BTreeMap::new();
    for question in rows
        .iter()
        .filter_map(|row| row.fields["question"].as_str())
    {
        *asked.entry(question.to_owned()).or_default() += 1;
    }
    let passages: Vec<Passage> = guides.iter().map(Passage::of_guide).collect();
    let mut missing: Vec<Missing> = asked
        .into_iter()
        .filter(|(question, _)| {
            Question::read(question).is_some_and(|it| it.best(&passages).0.is_empty())
        })
        .map(|(question, asked)| Missing { question, asked })
        .collect();
    missing.sort_by_key(|missing| std::cmp::Reverse(missing.asked));
    Ok(missing)
}

pub fn was_answered(event: &Event) -> bool {
    text_of_the_answer(event).is_some()
}

fn text_of_the_answer(event: &Event) -> Option<String> {
    match &event.moment {
        Moment::AfterTool {
            call,
            ended: Ended::Answered(answer),
        } if call.tool == format!("mcp__{}__{TOOL}", lane::TOOLS_SERVER) => {
            Some(texts_in(answer).join("\n"))
        }
        _ => None,
    }
}

fn texts_in(answer: &Value) -> Vec<&str> {
    match answer {
        Value::String(text) => vec![text],
        Value::Array(parts) => parts.iter().flat_map(texts_in).collect(),
        Value::Object(fields) => fields.values().flat_map(texts_in).collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) => Vec::new(),
    }
}

pub fn guides_in_the_answer(event: &Event) -> anyhow::Result<Vec<Guide>> {
    let Some((text, tree)) =
        text_of_the_answer(event).zip(paths::tree_of_ours_around(&event.folder))
    else {
        return Ok(Vec::new());
    };
    let mut guides = in_checkout(tree.folder())?.guides;
    guides.retain(|guide| text.contains(&Passage::of_guide(guide).whole()));
    Ok(guides)
}

#[cfg(test)]
mod tests {
    use super::{Docs, most_for_each, tool};

    struct None;

    impl Docs for None {
        const FILES: &'static [&'static str] = &[];
    }

    #[test]
    fn its_description_is_short_since_every_session_pays_for_it() {
        let count = tool::<None>().description.split_whitespace().count();
        assert!(count <= 40, "{count} words: write at most 40");
    }

    #[test]
    fn a_short_passage_leaves_its_room_to_the_long_ones() {
        for (sizes, most) in [
            (vec![10, 20, 30], 70),
            (vec![90, 10, 90], 45),
            (vec![90, 90, 90], 34),
            (vec![200], 100),
        ] {
            assert_eq!(
                most_for_each(100, sizes.clone()).min(100),
                most,
                "{sizes:?}"
            );
        }
    }
}
