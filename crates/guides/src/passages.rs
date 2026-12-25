use std::path::{Path, PathBuf};

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use crate::cues::words;
use crate::guide::Guide;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    pub title: String,
    pub heading: String,
    pub body: String,
    file: PathBuf,
    body_starts_on_line: Option<usize>,
}

struct Heading {
    text: String,
    starts_at: usize,
    ends_at: usize,
}

impl Passage {
    pub fn of_guide(guide: &Guide) -> Passage {
        let calls_for_it = guide.called_for_by(words::KIND.key).join(" ");
        Passage {
            title: format!("{}, a guide: {}", guide.file().display(), guide.cue),
            heading: format!("{} {} {calls_for_it}", guide.name, guide.cue),
            body: guide.body.clone(),
            file: guide.file().to_path_buf(),
            body_starts_on_line: None,
        }
    }

    fn of_section(file: &Path, text: &str, heading: Option<&Heading>, ends_at: usize) -> Passage {
        let whole = &text[heading.map_or(0, |heading| heading.ends_at)..ends_at];
        let body = whole.trim_start();
        let body_starts_at = ends_at - body.len();
        let line_of = |at: usize| text[..at].matches('\n').count() + 1;
        let place = match heading {
            Some(heading) => format!(
                "{}, line {}: {}",
                file.display(),
                line_of(heading.starts_at),
                heading.text
            ),
            None => format!("{}, its beginning", file.display()),
        };
        Passage {
            title: place,
            heading: heading.map_or_else(String::new, |heading| heading.text.clone()),
            body: body.trim_end().to_owned(),
            file: file.to_path_buf(),
            body_starts_on_line: Some(line_of(body_starts_at)),
        }
    }

    pub fn whole(&self) -> String {
        format!("{}\n\n{}", self.title, self.body)
    }

    pub fn within(&self, max_bytes: usize, weight: impl Fn(&str) -> f64) -> String {
        let whole = self.whole();
        if whole.len() <= max_bytes {
            return whole;
        }
        let room = max_bytes.saturating_sub(self.title.len() + LONGEST_ENDING + self.name_bytes());
        let fits = &self.body[..self.body.floor_char_boundary(room)];
        let kept = fits
            .rfind('\n')
            .map_or(fits, |line_ends_at| &fits[..=line_ends_at]);
        let ending = self.where_to_read_on(kept, weight);
        format!("{}\n\n{}\n\n{ending}", self.title, kept.trim_end())
    }

    fn name_bytes(&self) -> usize {
        self.file.as_os_str().len()
    }

    fn where_to_read_on(&self, kept: &str, weight: impl Fn(&str) -> f64) -> String {
        let file = self.file.display();
        let Some(first) = self.body_starts_on_line else {
            return format!("Cut here: read the rest in {file}.");
        };
        let next = first + kept.matches('\n').count();
        let mut closest: Option<(usize, &str, f64)> = None;
        for (line, text) in (next..).zip(self.body[kept.len()..].lines()) {
            let weighs = weight(text);
            if weighs > closest.map_or(0.0, |(_, _, most)| most) {
                closest = Some((line, text.trim(), weighs));
            }
        }
        let closest = closest.map_or_else(String::new, |(line, text, _)| {
            let quoted = &text[..text.floor_char_boundary(LONGEST_QUOTE)];
            let more = if quoted.len() < text.len() { "…" } else { "" };
            format!(" Of the rest, line {line} matches the question best:\n{quoted}{more}")
        });
        format!("Cut here: read on from line {next} of {file}.{closest}")
    }
}

const LONGEST_QUOTE: usize = 600;
const LONGEST_ENDING: usize = LONGEST_QUOTE + 160;

pub fn sections(file: &Path, text: &str) -> Vec<Passage> {
    let headings = headings(text);
    let ends = headings
        .iter()
        .map(|heading| heading.starts_at)
        .chain([text.len()]);
    let starts = std::iter::once(None).chain(headings.iter().map(Some));
    starts
        .zip(ends)
        .map(|(heading, ends_at)| Passage::of_section(file, text, heading, ends_at))
        .filter(|passage| !(passage.heading.is_empty() && passage.body.is_empty()))
        .collect()
}

fn headings(text: &str) -> Vec<Heading> {
    let options = Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS;
    let mut found: Vec<Heading> = Vec::new();
    let mut around = 0_usize;
    let mut is_in_a_heading = false;
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { .. }) if around == 0 => {
                is_in_a_heading = true;
                around += 1;
                found.push(Heading {
                    text: String::new(),
                    starts_at: range.start,
                    ends_at: range.end,
                });
            }
            Event::Start(_) => around += 1,
            Event::End(tag) => {
                around = around.saturating_sub(1);
                if matches!(tag, TagEnd::Heading(_)) && around == 0 {
                    is_in_a_heading = false;
                }
            }
            Event::Text(said) | Event::Code(said) if is_in_a_heading => {
                if let Some(heading) = found.last_mut() {
                    heading.text.push_str(&said);
                }
            }
            Event::SoftBreak if is_in_a_heading => {
                if let Some(heading) = found.last_mut() {
                    heading.text.push(' ');
                }
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "---\ntitle: greet\n---\nBefore.\n\n# Greet `once`\n\nBody.\n\n```sh\n# no heading\n```\n\n> # Quoted\n\n## Empty\n\nPart\n----\n\nLast.\n";

    #[test]
    fn a_page_is_cut_at_its_own_headings_and_each_part_knows_its_line() {
        let found = sections(Path::new("docs/a.md"), PAGE);
        let titles: Vec<&str> = found.iter().map(|it| it.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "docs/a.md, its beginning",
                "docs/a.md, line 6: Greet once",
                "docs/a.md, line 16: Empty",
                "docs/a.md, line 18: Part",
            ]
        );
        assert!(found[1].body.starts_with("Body.") && found[1].body.ends_with("> # Quoted"));
        assert_eq!(
            (found[2].body.as_str(), found[3].body.as_str()),
            ("", "Last.")
        );
        assert_eq!(sections(Path::new("a.md"), "# A\n").len(), 1);
        assert_eq!(sections(Path::new("a.md"), "\n"), []);
    }

    #[test]
    fn a_cut_part_ends_at_a_whole_line_and_names_the_next_and_the_closest() {
        let lines: Vec<String> = (0..100).map(|n| format!("line number {n}")).collect();
        let page = format!("# Long\n\n{}\n", lines.join("\n"));
        let passage = &sections(Path::new("a.md"), &page)[0];
        assert_eq!(passage.within(usize::MAX, |_| 0.0), passage.whole());
        let cut = passage.within(1200, |line| f64::from(line == "line number 90"));
        assert!(cut.len() <= 1200, "{}", cut.len());
        let (kept, ending) = cut.rsplit_once("\n\n").unwrap();
        let last = kept.lines().last().unwrap();
        let next = lines.iter().position(|line| line == last).unwrap() + 4;
        assert_eq!(
            ending,
            format!(
                "Cut here: read on from line {next} of a.md. Of the rest, line 93 matches the question best:\nline number 90"
            )
        );
        let one_line = format!("# Long\n\n{}", "ü".repeat(4000));
        let cut = sections(Path::new("a.md"), &one_line)[0].within(1200, |_| 0.0);
        assert!(cut.len() <= 1200 && cut.contains('ü'), "{cut}");
        assert!(
            cut.ends_with("Cut here: read on from line 3 of a.md."),
            "{cut}"
        );
    }
}
