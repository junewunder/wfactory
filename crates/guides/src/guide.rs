use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::asked::{self, Asked};
use crate::cues::failed::{self, Failed};
use crate::cues::finished::{self, Finished};
use crate::cues::{KINDS, commands, paths, words};
use crate::document::Named;
use crate::examples::{Block, blocks_in, without_marks};
use crate::quotes::{self, Quote};

pub use crate::document::BODY_MAX_WORDS;
pub const INSTRUCTIONS: &str = "Instructions kept beside the code they are about.";
pub const PERSONS_OWN: &str =
    "A preference of the person who opened this session, from a guide of their own:\n\n";
pub const FENCE: &str = "+++";
const FORM: &str = "begin it with a line +++, then cue = \"One line on when it applies.\" and paths = [\"src/**\"], words = [\"some words\"], commands = [\"git worktree add\"], reads = [\"vendor/**\"], uses = [\"streams@3\"], finished = { changed = [\"web/**\"], untouched = [\"mobile/**\"] } or failed = { check = \"tests\", output = \"some text it printed\" }, one or more of them, then another line +++ and the body, or from = \"docs/a.md#a-heading\" among them and no body";
const AREAS_FORM: &str = "write [[areas]], then paths = [\"src/**\"] and from = \"docs/a.md#a-heading\", once for each area";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Keeper {
    Repo,
    PersonForEveryRepo,
    PersonForThisRepo,
}

impl Keeper {
    pub fn is_a_person(self) -> bool {
        self != Keeper::Repo
    }

    pub fn logged(self) -> Option<&'static str> {
        match self {
            Keeper::Repo => None,
            Keeper::PersonForEveryRepo => Some("every_repo"),
            Keeper::PersonForThisRepo => Some("this_repo"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Guide {
    pub name: String,
    pub cue: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "is_given_after")]
    pub before: bool,
    #[serde(flatten)]
    called_for_by: BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished: Option<Finished>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<Failed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<Quote>,
    #[serde(flatten)]
    pub asked: Option<Asked>,
    pub body: String,
    #[serde(skip)]
    file: PathBuf,
    #[serde(skip)]
    keeper: Keeper,
    #[serde(skip)]
    area: usize,
    #[serde(skip)]
    blocks: Vec<Block>,
}

#[derive(Deserialize)]
struct Front {
    cue: String,
    reason: Option<String>,
    #[serde(default)]
    before: bool,
    finished: Option<toml::Value>,
    failed: Option<toml::Value>,
    from: Option<String>,
    areas: Option<Vec<Area>>,
    quotes: Option<toml::Value>,
    followed: Option<toml::Value>,
    avoided: Option<toml::Value>,
    #[serde(flatten)]
    called_for_by: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Area {
    paths: toml::Value,
    from: String,
}

struct Written {
    called_for_by: BTreeMap<String, Vec<String>>,
    from: Option<String>,
}

#[derive(Debug, Default)]
pub struct Read {
    pub guides: Vec<Guide>,
    pub faults: Vec<String>,
}

impl Guide {
    pub fn read(file: &Path, text: &str) -> Result<Guide, Vec<String>> {
        let Read { mut guides, faults } = Guide::every_in(file, text, Keeper::Repo, |document| {
            Err(format!(
                "its text is in {}, and only a checkout has that: give the guide a body",
                document.display()
            ))
        });
        match guides.pop() {
            Some(guide) if faults.is_empty() => Ok(guide),
            _ => Err(faults),
        }
    }

    pub(crate) fn every_in(
        file: &Path,
        text: &str,
        keeper: Keeper,
        document: impl Fn(&Path) -> Result<String, String>,
    ) -> Read {
        let mut read = Read::default();
        let (common, written) = match Guide::as_written(file, text, keeper) {
            Ok(parts) => parts,
            Err(faults) => {
                read.faults = faults;
                return read;
            }
        };
        for (
            area,
            Written {
                called_for_by,
                from,
            },
        ) in written.into_iter().enumerate()
        {
            let text = match &from {
                None => Ok((common.body.clone(), common.blocks.clone())),
                Some(from) => Named::read(from, common.folder())
                    .and_then(|named| given_and_blocks(&named, &document(named.path())?)),
            };
            match text {
                Ok((body, blocks)) => read.guides.push(Guide {
                    called_for_by,
                    from,
                    body,
                    area,
                    blocks,
                    ..common.clone()
                }),
                Err(fault) => read.faults.push(fault),
            }
        }
        read
    }

    pub(crate) fn every_area_in(file: &Path, text: &str) -> Result<Vec<Guide>, Vec<String>> {
        let (common, written) = Guide::as_written(file, text, Keeper::Repo)?;
        let areas = written
            .into_iter()
            .enumerate()
            .map(|(area, written)| Guide {
                called_for_by: written.called_for_by,
                from: written.from,
                area,
                ..common.clone()
            });
        Ok(areas.collect())
    }

    pub(crate) fn is_one(file: &Path, text: &str) -> bool {
        Guide::as_written(file, text, Keeper::Repo).is_ok()
    }

    fn as_written(
        file: &Path,
        text: &str,
        keeper: Keeper,
    ) -> Result<(Guide, Vec<Written>), Vec<String>> {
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
        let blocks = blocks_in(file, body.trim(), &(0..body.trim().len()));
        let body = without_marks(body.trim());
        let count = body.split_whitespace().count();
        let names_a_document = front.from.is_some() || front.areas.is_some();
        if names_a_document && count > 0 {
            faults.push(String::from(
                "it has both a body and from: leave out the body, or from and what it names",
            ));
        }
        if !names_a_document && !(1..=BODY_MAX_WORDS).contains(&count) {
            faults.push(format!(
                "its body has {count} words: write 1 to {BODY_MAX_WORDS}, or name a document with from"
            ));
        }
        let has_a_cue =
            !front.called_for_by.is_empty() || front.finished.is_some() || front.failed.is_some();
        if front.areas.is_some() && (has_a_cue || front.from.is_some()) {
            faults.push(format!(
                "beside its areas it has from or something else that calls for it: {AREAS_FORM}, and keep only cue and reason above them"
            ));
        }
        if front.areas.as_ref().is_some_and(Vec::is_empty) {
            faults.push(format!("its areas are empty: {AREAS_FORM}"));
        }
        if !has_a_cue && front.areas.is_none() {
            faults.push(format!(
                "nothing calls for it, so no session would get it: add one of {}",
                every_key()
            ));
        }
        let may_stop_a_call = front.areas.is_some()
            || [commands::KIND.key, paths::KIND.key]
                .iter()
                .any(|key| front.called_for_by.contains_key(*key));
        if front.before && !may_stop_a_call {
            faults.push(format!(
                "its before stops nothing, since only {} and {} are known before a call runs: add one of them, or leave out before",
                commands::KIND.key,
                paths::KIND.key
            ));
        }
        let called_for_by = called_for_by(front.called_for_by, &mut faults);
        let finished = front
            .finished
            .and_then(|written| finished::read(written, &mut faults));
        let failed = front
            .failed
            .and_then(|written| failed::read(written, &mut faults));
        let quotes = front
            .quotes
            .map_or_else(Vec::new, |written| quotes::read(written, &mut faults));
        let asked = asked::read(front.followed, front.avoided, &mut faults);
        let written = match front.areas {
            None => vec![Written {
                called_for_by,
                from: front.from,
            }],
            Some(areas) => areas
                .into_iter()
                .map(|area| area.written(&mut faults))
                .collect(),
        };
        if faults.is_empty() {
            let common = Guide {
                name,
                cue,
                reason,
                before: front.before,
                called_for_by: BTreeMap::new(),
                finished,
                failed,
                from: None,
                quotes,
                asked,
                body,
                file: file.to_path_buf(),
                keeper,
                area: 0,
                blocks,
            };
            Ok((common, written))
        } else {
            Err(faults)
        }
    }

    pub(crate) fn of_instructions(path: &str, body: String) -> Guide {
        Guide {
            name: path.to_owned(),
            cue: String::from(INSTRUCTIONS),
            reason: None,
            before: false,
            called_for_by: BTreeMap::new(),
            finished: None,
            failed: None,
            from: None,
            quotes: Vec::new(),
            asked: None,
            body,
            file: PathBuf::from(path),
            keeper: Keeper::Repo,
            area: 0,
            blocks: Vec::new(),
        }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    pub fn keeper(&self) -> Keeper {
        self.keeper
    }

    pub fn area(&self) -> usize {
        self.area
    }

    pub(crate) fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    pub fn introduction(&self) -> &'static str {
        if self.keeper.is_a_person() {
            PERSONS_OWN
        } else {
            ""
        }
    }

    pub fn as_told(&self) -> String {
        format!("{}{}", self.introduction(), self.body)
    }

    pub fn folder(&self) -> &Path {
        if self.keeper.is_a_person() {
            return Path::new("");
        }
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

    pub fn is_before_edits_alone(&self) -> bool {
        self.before && self.called_for_by(commands::KIND.key).is_empty()
    }

    pub fn stops_a_call(&self, may_stop_edits: &[&str]) -> bool {
        self.before
            && (!self.is_before_edits_alone() || may_stop_edits.contains(&self.name.as_str()))
    }

    pub fn has_its_words_in<'a>(&self, texts: impl IntoIterator<Item = &'a str>) -> bool {
        words::are_said_in(self, texts)
    }
}

impl Area {
    fn written(self, faults: &mut Vec<String>) -> Written {
        let paths = BTreeMap::from([(paths::KIND.key.to_owned(), self.paths)]);
        Written {
            called_for_by: called_for_by(paths, faults),
            from: Some(self.from),
        }
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde hands a field over by reference"
)]
fn is_given_after(before: &bool) -> bool {
    !before
}

fn given_and_blocks(named: &Named<'_>, text: &str) -> Result<(String, Vec<Block>), String> {
    let given = named.given_from(&without_marks(text))?;
    let part = named.part_of(text).unwrap_or(0..text.len());
    Ok((given, blocks_in(named.path(), text, &part)))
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
    let keys = KINDS
        .iter()
        .map(|kind| kind.key)
        .chain([finished::KEY, failed::KEY]);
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
                "its front matter has {key:?}, which means nothing: it takes cue, reason, before, from, areas, {}, {}, {}, {}",
                quotes::KEY,
                asked::FOLLOWED,
                asked::AVOIDED,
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
        for asked in [
            "followed = { command = \"make all\" }",
            "followed = { path = \"src/**\" }",
            "followed = { check = \"tests\" }",
            "avoided = { command = \"git stash\" }",
        ] {
            let guide = read(FILE, &format!("{FRONT}\n{asked}"), "c").unwrap();
            assert!(guide.asked.is_some(), "{asked}");
        }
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
            (
                FILE,
                "cue = \"a\"\nfailed = {}",
                "a",
                "names neither a check nor a text",
            ),
            (
                FILE,
                "cue = \"a\"\nfailed = { chek = \"b\", output = \"c\" }",
                "a",
                "names neither a check nor a text",
            ),
            (
                FILE,
                "cue = \"a\"\nfailed = { check = \"b\", output = \" \" }",
                "a",
                "output of failed is not one line",
            ),
            (
                FILE,
                "cue = \"a\"\nfailed = { output = \"b\\nc\" }",
                "a",
                "output of failed is not one line",
            ),
            (
                FILE,
                &format!("{FRONT}\nquotes = [{{ file = \"a.rs\", words = \" \" }}]"),
                "a",
                "its quotes is not a list",
            ),
            (
                FILE,
                &format!("{FRONT}\nquotes = [{{ file = \"../a.rs\", words = \"b\" }}]"),
                "a",
                "in quotes, ",
            ),
            (
                FILE,
                "cue = \"a\"\nbefore = true\nwords = [\"b\"]",
                "a",
                "its before stops nothing",
            ),
            (
                FILE,
                &format!("{FRONT}\nbefore = \"yes\""),
                "a",
                "cannot be read",
            ),
            (
                FILE,
                &format!("{FRONT}\nfollowed = \"make\""),
                "a",
                "its followed is not one command, path or check",
            ),
            (
                FILE,
                &format!("{FRONT}\nfollowed = {{ command = \"make\", path = \"b\" }}"),
                "a",
                "its followed is not one command, path or check",
            ),
            (
                FILE,
                &format!("{FRONT}\nfollowed = {{ command = \"cd a && make\" }}"),
                "a",
                "in followed, ",
            ),
            (
                FILE,
                &format!("{FRONT}\nfollowed = {{ path = \"../b\" }}"),
                "a",
                "in followed, ",
            ),
            (
                FILE,
                &format!("{FRONT}\nfollowed = {{ check = \" \" }}"),
                "a",
                "in followed, ",
            ),
            (
                FILE,
                &format!("{FRONT}\navoided = {{ path = \"b\" }}"),
                "a",
                "its avoided is not one command",
            ),
            (
                FILE,
                &format!(
                    "{FRONT}\nfollowed = {{ check = \"b\" }}\navoided = {{ command = \"c\" }}"
                ),
                "a",
                "both followed and avoided",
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
    fn a_guide_that_names_a_document_has_no_body_and_areas_stand_alone() {
        let every = |front: &str, body: &str| {
            let text = format!("+++\ncue = \"a\"\n{front}\n+++\n{body}\n");
            Guide::every_in(Path::new(FILE), &text, Keeper::Repo, |path| {
                Ok(format!("Text of {}.", path.display()))
            })
        };
        let from = "paths = [\"b\"]\nfrom = \"docs/a.md\"";
        let read_one = every(from, "");
        assert_eq!(read_one.faults, [""; 0]);
        assert_eq!(read_one.guides[0].body, "Text of apps/a/docs/a.md.");
        assert_eq!(read_one.guides[0].from.as_deref(), Some("docs/a.md"));
        let area = "[[areas]]\npaths = [\"b\"]\nfrom = \"docs/a.md\"";
        let broken = "[[areas]]\npaths = [\"c\"]\nfrom = \"docs/a.md#gone\"";
        let some = every(&format!("{area}\n{broken}\n{area}"), "");
        assert_eq!((some.guides.len(), some.faults.len()), (2, 1));
        for (front, body, says) in [
            (from, "Greet.", "both a body and from"),
            (area, "Greet.", "both a body and from"),
            (&format!("{from}\n{area}"), "", "beside its areas"),
            (&format!("paths = [\"b\"]\n{area}"), "", "beside its areas"),
            ("areas = []", "", "its areas are empty"),
            ("from = \"docs/a.md\"", "", "nothing calls for it"),
            (&area.replace("[\"b\"]", "[\"../b\"]"), "", "in paths, "),
            (&area.replace("paths", "words"), "", "cannot be read"),
        ] {
            let refused = every(front, body);
            assert!(refused.guides.is_empty(), "{says}");
            assert!(
                matches!(&refused.faults[..], [fault] if fault.contains(says)),
                "{says}: {:?}",
                refused.faults
            );
        }
        let alone = read(FILE, &format!("cue = \"a\"\n{from}"), "").unwrap_err();
        assert!(alone[0].contains("only a checkout has that"), "{alone:?}");
    }

    #[test]
    fn marking_a_block_of_a_section_at_the_limit_changes_nothing_of_what_a_session_gets() {
        let given = |words: usize, fence: &str| {
            let section = format!("# A\n\n{}\n\n{fence}\nmake\n```", "word ".repeat(words));
            let text = "+++\ncue = \"a\"\npaths = [\"b\"]\nfrom = \"docs/a.md#a\"\n+++\n";
            let mut read = Guide::every_in(Path::new(FILE), text, Keeper::Repo, |_| {
                Ok(format!("{section}\n\n# B\n"))
            });
            read.guides.pop().unwrap()
        };
        let around_the_section = "# A ```sh make ```".split(' ').count();
        let at_the_limit = BODY_MAX_WORDS - around_the_section;
        for (words, is_whole) in [(at_the_limit, true), (at_the_limit + 1, false)] {
            let marked = given(words, "```sh runs");
            assert_eq!(marked.body, given(words, "```sh").body);
            assert_eq!(marked.body.starts_with("# A"), is_whole, "{}", marked.body);
            assert!(marked.blocks()[0].mark.is_some());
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
