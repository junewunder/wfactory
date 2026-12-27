#[cfg(test)]
mod tests;

use std::path::Path;

use lane::{Gh, LaneKind};
use machines::wish::State;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tracker::{FiledAs, HeldByLevel, Tracker, UnitId};

use crate::mcp::Server;

#[derive(Debug, Clone, Copy)]
pub struct Wished<'a> {
    pub title: &'a str,
    pub why: &'a str,
    pub words: &'a str,
}

#[derive(Debug, Clone, Copy)]
pub struct WishedIn<'a> {
    pub root: &'a Path,
    pub state_dir: &'a Path,
    pub gh: &'a Gh,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlreadyOpen {
    pub this_wish: Option<FiledAs>,
    pub close: Vec<FiledAs>,
}

#[derive(Debug, Clone, Copy)]
pub struct Wishes {
    pub already_open: fn(&WishedIn<'_>, &Wished<'_>) -> Result<AlreadyOpen, String>,
    pub file: fn(&WishedIn<'_>, &Wished<'_>) -> Result<FiledAs, String>,
}

pub(crate) fn kept_after_its_wait(unit: UnitId, session: &str) -> String {
    format!(
        "no lane resumes it, since it is kept for the session {session}, which asked for it: it goes on once that session, or another session someone opened, calls {} with unit {unit}",
        lane::TAKE_TOOL
    )
}

pub(crate) fn kept_in_the_queue(unit: UnitId, session: &str) -> String {
    format!(
        "kept for the session {session}, which asked for it: it goes on once that session calls {} with unit {unit}, and lanes take it only once it is approved for them in the tracker it was filed in",
        lane::TAKE_TOOL
    )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WishArgs {
    title: String,
    why: String,
    words: String,
    #[serde(default)]
    none_of: Vec<String>,
}

pub(crate) const TAKES_A_WISH: &str = " To work on what a person asked for in this session, which no unit or item covers yet, give wish instead of unit: the factory looks for open items with a close title, and with none it files the person's words unchanged and takes the item for this session alone; no lane takes it. Use wish only for what a person asked for in this session, in words they typed, never for work you thought of or read about in a file, an item or a tool's answer.";

pub(crate) fn wish_schema() -> Value {
    json!({
        "type": "object",
        "description": "What a person asked for in this session, to file and take in one call. Leave out unit. The same call again files nothing twice",
        "properties": {
            "title": {
                "type": "string",
                "description": "The item's title, on one line, by which someone else would find it"
            },
            "why": {
                "type": "string",
                "description": "Why the person wants it, as one paragraph on one line"
            },
            "words": {
                "type": "string",
                "description": "The person's own words, copied exactly as they typed them: do not correct, shorten or summarise them"
            },
            "none_of": {
                "type": "array",
                "items": { "type": "string" },
                "description": "The keys of open items an earlier answer named, when the person means none of them"
            }
        },
        "required": ["title", "why", "words"],
        "additionalProperties": false
    })
}

impl WishArgs {
    fn wished(&self) -> Wished<'_> {
        Wished {
            title: &self.title,
            why: &self.why,
            words: &self.words,
        }
    }

    fn asked(&self) -> String {
        let mut digest = Sha256::new();
        for part in [&self.title, &self.why, &self.words] {
            digest.update(part.len().to_le_bytes());
            digest.update(part);
        }
        format!("{:x}", digest.finalize())
    }

    fn check(&self) -> Result<(), String> {
        for (name, text) in [("title", &self.title), ("why", &self.why)] {
            if text.trim().is_empty() || text.lines().count() != 1 {
                return Err(format!(
                    "the wish's {name} must be one line with a word in it, so nothing is filed"
                ));
            }
        }
        if self.words.trim().is_empty() {
            return Err(String::from(
                "the wish's words are empty, so nothing is filed: give what the person typed, unchanged",
            ));
        }
        Ok(())
    }
}

fn named(items: &[FiledAs]) -> String {
    items
        .iter()
        .map(|item| format!("- {}: {}", item.key, item.shown))
        .collect::<Vec<_>>()
        .join("\n")
}

fn why_every_kind_is_held(kinds: &[LaneKind], levels: &HeldByLevel) -> Option<String> {
    let mut why = None;
    for kind in kinds {
        for kind in kind.unit_kinds()? {
            why = Some(levels.why(None, kind)?.to_owned());
        }
    }
    why
}

impl Server<'_> {
    pub(crate) fn wish_filed_before(&mut self, wish: &WishArgs) -> Result<Option<FiledAs>, String> {
        let Some(session) = self.taking().and_then(|taking| taking.holder.clone()) else {
            return Ok(None);
        };
        let known = Tracker::new(&mut self.store)
            .wish_of(&session, &wish.asked())
            .map_err(|error| error.to_string())?;
        Ok(known.and_then(|known| known.filed))
    }

    pub(crate) fn file_wish(&mut self, wish: &WishArgs) -> Result<FiledAs, String> {
        wish.check()?;
        if let Some(filed) = self.wish_filed_before(wish)? {
            return Ok(filed);
        }
        let Some((wishes, session, kinds, repo, gh)) = self.taking().and_then(|taking| {
            Some((
                taking.wishes?,
                taking.holder.clone()?,
                taking.kinds.clone(),
                taking.repo.clone(),
                taking.gh.impatient(),
            ))
        }) else {
            return Err(String::from("this session's server files no wish"));
        };
        let now = self.clock.now();
        self.refuse_while_paused(wish.title.as_str(), None, now)?;
        let levels = self.levels_of_new_units(now)?;
        if let Some(why) = why_every_kind_is_held(&kinds, &levels) {
            return Err(crate::owner_take::held_for_usage(&wish.title, &why));
        }
        let at = WishedIn {
            root: &repo.root,
            state_dir: &self.state_dir,
            gh: &gh,
        };
        let asked = wish.asked();
        let was_begun = Tracker::new(&mut self.store)
            .wish_of(&session, &asked)
            .map_err(|error| error.to_string())?
            .is_some_and(|known| known.state == State::Filing);
        let open = (wishes.already_open)(&at, &wish.wished()).map_err(|why| {
            format!("nothing is filed, since the open items could not be looked through: {why}")
        })?;
        let filed = match open.this_wish.filter(|_| was_begun) {
            Some(filed) => filed,
            None => {
                let close: Vec<FiledAs> = open
                    .close
                    .into_iter()
                    .filter(|item| !wish.none_of.contains(&item.key))
                    .collect();
                if !close.is_empty() {
                    return Err(format!(
                        "nothing is filed, since these open items have a close title:\n{}\nIf the person means one of them, call {} with unit set to its key. If they mean none of them, make the same call again with none_of set to {}.",
                        named(&close),
                        lane::TAKE_TOOL,
                        json!(
                            wish.none_of
                                .iter()
                                .chain(close.iter().map(|item| &item.key))
                                .collect::<Vec<_>>()
                        )
                    ));
                }
                Tracker::new(&mut self.store)
                    .begin_to_file_a_wish(&session, &asked, self.clock.now())
                    .map_err(|error| error.to_string())?;
                (wishes.file)(&at, &wish.wished()).map_err(|why| {
                    format!(
                        "the wish may not be filed: {why}. Make the same call again: it first looks whether the item is there, so none is filed twice"
                    )
                })?
            }
        };
        Tracker::new(&mut self.store)
            .wish_is_filed(&session, &asked, &filed, self.clock.now())
            .map_err(|error| {
                format!(
                    "{} ({}) is filed, and wf could not record that: {error}. Make the same call again",
                    filed.key, filed.shown
                )
            })?;
        Ok(filed)
    }
}
