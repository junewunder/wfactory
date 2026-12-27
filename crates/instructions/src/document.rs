use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

pub const FENCE: &str = "+++";
pub const EXTENSION: &str = "md";
pub const FOLDER: &str = "guides";
pub const BODY_MAX_WORDS: usize = 200;

const FIRST_PARAGRAPH_MAX_WORDS: usize = 60;
const THE_HEADINGS: &str = "Its headings:";
const FRONT_MATTER_FENCES: [&str; 2] = ["---", "+++"];

pub fn split_guide(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix(FENCE)?.strip_prefix('\n')?;
    let (front, body) = rest.split_once(&format!("\n{FENCE}"))?;
    (body.is_empty() || body.starts_with('\n')).then_some((front, body))
}

pub fn is_a_guides_file(file: &Path) -> bool {
    file.extension().is_some_and(|found| found == EXTENSION)
        && file
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|folder| folder == FOLDER)
}

pub fn without_its_anchor(from: &str) -> &str {
    from.split_once('#').map_or(from, |(document, _)| document)
}

pub struct Named<'a> {
    path: PathBuf,
    anchor: Option<&'a str>,
}

impl<'a> Named<'a> {
    pub fn read(from: &'a str, folder: &Path) -> Result<Named<'a>, String> {
        let (path, anchor) = match from.split_once('#') {
            Some((path, anchor)) => (path, Some(anchor)),
            None => (from, None),
        };
        let mut parts = Path::new(path).components();
        if path.trim().is_empty() || !parts.all(|part| matches!(part, Component::Normal(_))) {
            return Err(format!(
                "from = {from:?} names no document below the folder that holds {FOLDER}: write its path relative to that folder, such as docs/a.md or docs/a.md#a-heading"
            ));
        }
        Ok(Named {
            path: folder.join(path),
            anchor,
        })
    }

    pub fn whole(path: &str) -> Named<'static> {
        Named {
            path: PathBuf::from(path),
            anchor: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn given_from(&self, text: &str) -> Result<String, String> {
        let document = Document::read(text);
        let path = self.path.display();
        let what = match self.anchor {
            None => path.to_string(),
            Some(anchor) => format!("the section #{anchor} of {path}"),
        };
        let range = self.range_in(&document).ok_or_else(|| {
            format!(
                "{path} has no heading #{}: {}",
                self.anchor.unwrap_or_default(),
                document.anchors()
            )
        })?;
        let whole = text[range.clone()].trim();
        let past_its_own_heading = range.start + usize::from(self.anchor.is_some());
        match words(whole) {
            0 => Err(format!("{what} is empty")),
            count if count > BODY_MAX_WORDS => {
                Ok(document.outline(&what, count, &(past_its_own_heading..range.end)))
            }
            _ => Ok(whole.to_owned()),
        }
    }

    pub fn part_of(&self, text: &str) -> Option<Range<usize>> {
        self.range_in(&Document::read(text))
    }

    fn range_in(&self, document: &Document<'_>) -> Option<Range<usize>> {
        match self.anchor {
            None => Some(0..document.text.len()),
            Some(anchor) => document.section(anchor),
        }
    }
}

struct Heading {
    level: HeadingLevel,
    at: usize,
    title: String,
    anchor: String,
}

struct Document<'a> {
    text: &'a str,
    headings: Vec<Heading>,
    paragraphs: Vec<Range<usize>>,
}

impl<'a> Document<'a> {
    fn read(text: &'a str) -> Document<'a> {
        let skipped = front_matter_length(text);
        let mut headings: Vec<Heading> = Vec::new();
        let mut paragraphs = Vec::new();
        let mut taken = BTreeSet::new();
        let mut depth = 0_usize;
        let mut open: Option<Heading> = None;
        let parser = Parser::new_ext(&text[skipped..], Options::ENABLE_TABLES);
        for (event, range) in parser.into_offset_iter() {
            let range = range.start + skipped..range.end + skipped;
            match &event {
                Event::Start(Tag::Heading { level, .. }) if depth == 0 => {
                    open = Some(Heading {
                        level: *level,
                        at: range.start,
                        title: String::new(),
                        anchor: String::new(),
                    });
                }
                Event::Start(Tag::Paragraph) if depth == 0 => paragraphs.push(range),
                Event::End(TagEnd::Heading(_)) => {
                    headings.extend(open.take().map(|heading| Heading {
                        anchor: anchor_of(&heading.title, &mut taken),
                        ..heading
                    }));
                }
                Event::Text(said) | Event::Code(said) => {
                    if let Some(heading) = &mut open {
                        heading.title.push_str(said);
                    }
                }
                Event::SoftBreak | Event::HardBreak => {
                    if let Some(heading) = &mut open {
                        heading.title.push(' ');
                    }
                }
                _ => {}
            }
            match event {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth -= 1,
                _ => {}
            }
        }
        Document {
            text,
            headings,
            paragraphs,
        }
    }

    fn section(&self, anchor: &str) -> Option<Range<usize>> {
        let first = self.headings.iter().position(|it| it.anchor == anchor)?;
        let (heading, later) = self.headings[first..].split_first()?;
        let next = later.iter().find(|it| it.level <= heading.level);
        Some(heading.at..next.map_or(self.text.len(), |next| next.at))
    }

    fn anchors(&self) -> String {
        if self.headings.is_empty() {
            return String::from("it has no headings, so name the document alone");
        }
        let anchors: Vec<String> = self
            .headings
            .iter()
            .map(|heading| format!("#{}", heading.anchor))
            .collect();
        format!("its headings are {}", anchors.join(", "))
    }

    fn outline(&self, what: &str, count: usize, range: &Range<usize>) -> String {
        let mut parts = vec![format!(
            "Read {what} before you go on. It has {count} words, too many to give here, so this is only what it is about."
        )];
        let first = self.paragraphs.iter().find(|it| range.contains(&it.start));
        parts.extend(first.map(|it| shortened(&self.text[it.clone()])));
        let below: Vec<&Heading> = self
            .headings
            .iter()
            .filter(|it| range.contains(&it.at))
            .collect();
        if !below.is_empty() {
            let used: usize = parts.iter().map(|part| words(part)).sum();
            let room = BODY_MAX_WORDS.saturating_sub(used + words(THE_HEADINGS));
            parts.push(format!("{THE_HEADINGS}\n{}", that_fit(&below, room)));
        }
        parts.join("\n\n")
    }
}

pub fn words(text: &str) -> usize {
    text.split_whitespace().count()
}

fn front_matter_length(text: &str) -> usize {
    let mut lines = text.split_inclusive('\n');
    let first = lines.next().unwrap_or_default();
    let fence = first.trim_end();
    if !FRONT_MATTER_FENCES.contains(&fence) {
        return 0;
    }
    let mut length = first.len();
    for (index, line) in lines.enumerate() {
        length += line.len();
        if index == 0 && line.trim().is_empty() {
            return 0;
        }
        if line.trim_end() == fence {
            return length;
        }
    }
    0
}

fn anchor_of(title: &str, taken: &mut BTreeSet<String>) -> String {
    let plain: String = title
        .to_lowercase()
        .chars()
        .filter_map(|letter| match letter {
            ' ' => Some('-'),
            '-' | '_' => Some(letter),
            _ => letter.is_alphanumeric().then_some(letter),
        })
        .collect();
    let mut anchor = plain.clone();
    let mut again = 0;
    while !taken.insert(anchor.clone()) {
        again += 1;
        anchor = format!("{plain}-{again}");
    }
    anchor
}

fn shortened(paragraph: &str) -> String {
    let all: Vec<&str> = paragraph.split_whitespace().collect();
    match all.get(..FIRST_PARAGRAPH_MAX_WORDS) {
        Some(first) if all.len() > first.len() => format!("{}…", first.join(" ")),
        _ => all.join(" "),
    }
}

fn that_fit(headings: &[&Heading], room: usize) -> String {
    let more = |count: usize| format!("and {count} more");
    let lines: Vec<String> = headings
        .iter()
        .map(|it| format!("{} {}", "#".repeat(it.level as usize), it.title))
        .collect();
    let needed: usize = lines.iter().map(|line| words(line)).sum();
    if needed <= room {
        return lines.join("\n");
    }
    let mut highest_first: Vec<usize> = (0..headings.len()).collect();
    highest_first.sort_by_key(|index| headings[*index].level);
    let mut left = room.saturating_sub(words(&more(headings.len())));
    let mut shown: BTreeSet<usize> = BTreeSet::new();
    for index in highest_first {
        let Some(rest) = left.checked_sub(words(&lines[index])) else {
            break;
        };
        left = rest;
        shown.insert(index);
    }
    let mut told: Vec<String> = shown.iter().map(|index| lines[*index].clone()).collect();
    told.push(more(headings.len() - shown.len()));
    told.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "---\ntitle: Made up\n---\n\n# Providers\n\nWho sends.\n\n## Retries, `again`?\n\nTry twice.\n\n```sh\n# Not a heading\n```\n\n### Waiting\n\nWait.\n\nLimits\n------\n\nTen.\n\n## Limits\n\nTwenty.\n";

    fn given(from: &str, text: &str) -> Result<String, String> {
        Named::read(from, Path::new("apps/a"))?.given_from(text)
    }

    fn many(count: usize) -> String {
        vec!["word"; count].join(" ")
    }

    #[test]
    fn a_section_ends_at_the_next_heading_of_its_level_or_higher_and_code_has_none() {
        for (from, text) in [
            (
                "d.md#retries-again",
                "## Retries, `again`?\n\nTry twice.\n\n```sh\n# Not a heading\n```\n\n### Waiting\n\nWait.",
            ),
            ("d.md#waiting", "### Waiting\n\nWait."),
            ("d.md#limits", "Limits\n------\n\nTen."),
            ("d.md#limits-1", "## Limits\n\nTwenty."),
            ("d.md", DOC.trim()),
        ] {
            assert_eq!(given(from, DOC).unwrap(), text, "{from}");
        }
    }

    #[test]
    fn a_heading_that_is_not_there_is_refused_with_those_that_are() {
        let refused = given("d.md#not-a-heading", DOC).unwrap_err();
        assert_eq!(
            refused,
            "apps/a/d.md has no heading #not-a-heading: its headings are #providers, #retries-again, #waiting, #limits, #limits-1"
        );
        let refused = given("d.md#a", "Plain.").unwrap_err();
        assert!(refused.contains("it has no headings"), "{refused}");
        assert!(given("d.md", " \n").unwrap_err().contains("is empty"));
        for from in ["", "#a", "/d.md", "../d.md", "./d.md"] {
            let refused = given(from, DOC).unwrap_err();
            assert!(refused.contains("names no document"), "{from}: {refused}");
        }
    }

    #[test]
    fn a_text_over_the_limit_gives_its_first_paragraph_and_headings_and_not_its_start() {
        let long = format!("{DOC}\n{}\n", many(BODY_MAX_WORDS));
        let whole = given("d.md", &long).unwrap();
        assert!(
            whole.starts_with("Read apps/a/d.md before you go on."),
            "{whole}"
        );
        assert!(
            whole.ends_with(
                "\n\nWho sends.\n\nIts headings:\n# Providers\n## Retries, again?\n### Waiting\n## Limits\n## Limits"
            ),
            "{whole}"
        );
        let long = format!("# B\n\nOf b.\n\n## C\n\n{}\n\n# D\n", many(BODY_MAX_WORDS));
        let section = given("d.md#b", &long).unwrap();
        assert!(
            section.starts_with("Read the section #b of apps/a/d.md before"),
            "{section}"
        );
        assert!(
            section.ends_with("\n\nOf b.\n\nIts headings:\n## C"),
            "{section}"
        );
        let at_the_limit = many(BODY_MAX_WORDS);
        assert_eq!(given("d.md", &at_the_limit).unwrap(), at_the_limit);
    }

    #[test]
    fn an_outline_keeps_to_the_limit_and_leaves_out_the_lowest_headings_first() {
        let mut long = format!("# Top\n\n{}\n", many(2000));
        for chapter in 0..20 {
            long += &format!("\n## Chapter {chapter}\n\n### Low a {chapter}\n\n### Low b\n");
        }
        let told = given("d.md", &long).unwrap();
        assert!(words(&told) <= BODY_MAX_WORDS, "{}: {told}", words(&told));
        assert_eq!(
            told.matches(" word").count() + 1,
            FIRST_PARAGRAPH_MAX_WORDS + 1
        );
        assert_eq!(told.matches("\n## Chapter").count(), 20, "{told}");
        let shown = told.matches("\n### Low").count();
        assert!(shown > 0, "{told}");
        assert!(
            told.ends_with(&format!("\nand {} more", 40 - shown)),
            "{told}"
        );
    }
}
