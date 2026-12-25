use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cues::finished::{self, Finished};
use crate::cues::{KINDS, words};

pub const BODY_MAX_WORDS: usize = 200;
pub const FENCE: &str = "+++";
const FORM: &str = "begin it with a line +++, then cue = \"One line on when it applies.\" and paths = [\"src/**\"], words = [\"some words\"] or finished = { changed = [\"web/**\"], untouched = [\"mobile/**\"] }, one or more of them, then another line +++ and the body";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Guide {
    pub name: String,
    pub cue: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(flatten)]
    called_for_by: BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished: Option<Finished>,
    pub body: String,
    #[serde(skip)]
    file: PathBuf,
}

#[derive(Deserialize)]
struct Front {
    cue: String,
    reason: Option<String>,
    finished: Option<toml::Value>,
    #[serde(flatten)]
    called_for_by: BTreeMap<String, toml::Value>,
}

impl Guide {
    pub fn read(file: &Path, text: &str) -> Result<Guide, Vec<String>> {
        let text = text.replace("\r\n", "\n");
        let (front, body) =
            split(&text).ok_or_else(|| vec![format!("it has no front matter: {FORM}")])?;
        let front: Front = toml::from_str(front).map_err(|error| {
            vec![format!(
                "its front matter cannot be read: {}. To mend it, {FORM}",
                error.message()
            )]
        })?;
        let name = file
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut faults = Vec::new();
        if !is_name(&name) {
            faults.push(format!(
                "{name:?} is no name for a guide: name the file with lowercase letters, digits and dashes, a letter first"
            ));
        }
        let cue = front.cue.trim().to_owned();
        if cue.is_empty() || cue.lines().count() != 1 {
            faults.push("its cue is not one line: say in one line when it applies".to_owned());
        }
        let reason = front.reason.map(|reason| reason.trim().to_owned());
        if reason.as_deref() == Some("") {
            faults.push(
                "its reason is empty: say why no check can hold it, or leave it out".to_owned(),
            );
        }
        let body = body.trim().to_owned();
        let count = body.split_whitespace().count();
        if !(1..=BODY_MAX_WORDS).contains(&count) {
            faults.push(format!(
                "its body has {count} words: write 1 to {BODY_MAX_WORDS}"
            ));
        }
        if front.called_for_by.is_empty() && front.finished.is_none() {
            faults.push(format!(
                "nothing calls for it, so no session would get it: add one of {}",
                every_key()
            ));
        }
        let called_for_by = called_for_by(front.called_for_by, &mut faults);
        let finished = front
            .finished
            .and_then(|written| finished::read(written, &mut faults));
        if faults.is_empty() {
            Ok(Guide {
                name,
                cue,
                reason,
                called_for_by,
                finished,
                body,
                file: file.to_path_buf(),
            })
        } else {
            Err(faults)
        }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    pub fn folder(&self) -> &Path {
        self.file
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new(""))
    }

    pub fn called_for_by(&self, key: &str) -> &[String] {
        self.called_for_by.get(key).map_or(&[], Vec::as_slice)
    }

    pub fn every_cue(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.called_for_by
            .iter()
            .map(|(key, written)| (key.as_str(), written.as_slice()))
    }

    pub fn has_its_words_in<'a>(&self, texts: impl IntoIterator<Item = &'a str>) -> bool {
        words::are_said_in(self, texts)
    }
}

fn split(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix(FENCE)?.strip_prefix('\n')?;
    let (front, body) = rest.split_once(&format!("\n{FENCE}"))?;
    (body.is_empty() || body.starts_with('\n')).then_some((front, body))
}

pub fn is_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .chars()
            .all(|it| it.is_ascii_lowercase() || it.is_ascii_digit() || it == '-')
}

fn every_key() -> String {
    let keys = KINDS.iter().map(|kind| kind.key).chain([finished::KEY]);
    keys.collect::<Vec<_>>().join(", ")
}

fn called_for_by(
    written: BTreeMap<String, toml::Value>,
    faults: &mut Vec<String>,
) -> BTreeMap<String, Vec<String>> {
    let mut read = BTreeMap::new();
    for (key, value) in written {
        let Some(kind) = KINDS.iter().find(|kind| kind.key == key) else {
            faults.push(format!(
                "its front matter has {key:?}, which means nothing: it takes cue, reason, {}",
                every_key()
            ));
            continue;
        };
        match value.try_into::<Vec<String>>() {
            Ok(values) if !values.is_empty() => {
                let wrong = values.iter().filter_map(|value| (kind.fault)(value));
                faults.extend(wrong.map(|why| format!("in {key}, {why}")));
                read.insert(key, values);
            }
            Ok(_) | Err(_) => faults.push(format!(
                "its {key} is no list of texts with something in it: write {key} = [\"...\"]"
            )),
        }
    }
    read
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "apps/a/guides/greet.md";
    const FRONT: &str =
        "cue = \"This may greet.\"\npaths = [\"src/**\"]\nwords = [\"greeting card\"]";

    fn read(file: &str, front: &str, body: &str) -> Result<Guide, Vec<String>> {
        Guide::read(Path::new(file), &format!("+++\n{front}\n+++\n\n{body}\n"))
    }

    #[test]
    fn a_guide_is_its_front_matter_and_its_body_whatever_ends_its_lines() {
        let guide = read(FILE, FRONT, "Greet.\n\nThen part.").unwrap();
        assert_eq!(
            (guide.name.as_str(), guide.cue.as_str(), guide.body.as_str()),
            ("greet", "This may greet.", "Greet.\n\nThen part.")
        );
        assert_eq!(guide.folder(), Path::new("apps/a"));
        assert_eq!(guide.called_for_by("paths"), ["src/**"]);
        let windows = format!("+++\n{FRONT}\n+++\nGreet.\n\nThen part.\n").replace('\n', "\r\n");
        assert_eq!(Guide::read(Path::new(FILE), &windows), Ok(guide));
        assert_eq!(
            read("guides/top.md", FRONT, "Greet.").unwrap().folder(),
            Path::new("")
        );
    }

    #[test]
    fn a_guide_with_a_part_missing_or_a_body_over_200_words_is_refused_with_the_part_named() {
        let longest = vec!["word"; BODY_MAX_WORDS].join(" \n");
        assert!(read(FILE, FRONT, &longest).is_ok());
        assert!(read(FILE, "cue = \"a\"\npaths = [\"b\"]", "c").is_ok());
        assert!(read(FILE, "cue = \"a\"\nwords = [\"b\"]", "c").is_ok());
        let finished = "cue = \"a\"\nfinished = { changed = [\"b\"], untouched = [\"c\"] }";
        assert!(read(FILE, finished, "c").is_ok());
        let too_long = format!("{longest} word");
        for (file, front, body, says) in [
            ("guides/README.md", FRONT, "a", "\"README\" is no name"),
            (FILE, "paths = [\"b\"]", "a", "missing field `cue`"),
            (FILE, "cue = ", "a", "cannot be read"),
            (FILE, "cue = \" \"\npaths = [\"b\"]", "a", "not one line"),
            (
                FILE,
                "cue = \"a\\nb\"\npaths = [\"b\"]",
                "a",
                "not one line",
            ),
            (FILE, "cue = \"a\"", "a", "nothing calls for it"),
            (
                FILE,
                "cue = \"a\"\nreason = \" \"\npaths = [\"b\"]",
                "a",
                "its reason is empty",
            ),
            (FILE, "cue = \"a\"\npaths = []", "a", "its paths is no list"),
            (
                FILE,
                "cue = \"a\"\npaths = \"b\"",
                "a",
                "its paths is no list",
            ),
            (FILE, "cue = \"a\"\npaths = [\"../b\"]", "a", "in paths, "),
            (FILE, "cue = \"a\"\nwords = [\"--\"]", "a", "in words, "),
            (
                FILE,
                "cue = \"a\"\npath = [\"b\"]",
                "a",
                "\"path\", which means",
            ),
            (
                FILE,
                "cue = \"a\"\nfinished = { changed = [\"b\"] }",
                "a",
                "its finished is not two lists",
            ),
            (
                FILE,
                "cue = \"a\"\nfinished = { changed = [], untouched = [\"b\"] }",
                "a",
                "its finished is not two lists",
            ),
            (
                FILE,
                "cue = \"a\"\nfinished = { changed = [\"b\"], untouched = [\"../c\"] }",
                "a",
                "in untouched of finished, ",
            ),
            (FILE, FRONT, " ", "has 0 words"),
            (FILE, FRONT, &too_long, "has 201 words"),
        ] {
            let faults = read(file, front, body).unwrap_err();
            assert!(
                matches!(&faults[..], [fault] if fault.contains(says)),
                "{says}: {faults:?}"
            );
        }
        for text in [
            "",
            "Greet.",
            "+++\ncue = \"a\"\n",
            "+++\ncue = \"a\"\n++++\na",
        ] {
            let faults = Guide::read(Path::new(FILE), text).unwrap_err();
            assert!(faults[0].contains("no front matter"), "{text}: {faults:?}");
        }
    }

    #[test]
    fn words_call_for_a_guide_only_as_whole_words_in_their_order() {
        let guide = read(FILE, FRONT, "Greet.").unwrap();
        assert!(guide.has_its_words_in(["no", "Send a Greeting\n`card`, please."]));
        for other in ["Send greeting cards.", "a card, a greeting", "greeting"] {
            assert!(!guide.has_its_words_in([other]), "{other}");
        }
    }
}
