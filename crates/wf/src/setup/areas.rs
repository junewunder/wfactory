use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

#[derive(Default)]
pub struct Row {
    pub areas: Vec<String>,
    pub links: Vec<Link>,
}

#[derive(Default)]
pub struct Link {
    pub target: String,
    pub label: String,
}

#[derive(Default)]
pub struct Mentions {
    pub rows: Vec<Row>,
    pub first: Vec<String>,
}

pub fn markdown(file: &str) -> bool {
    let lower = file.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown")
}

pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .map(|word| {
            word.trim_matches(['(', ')', '"', '\'', ',', ':', ';', '!'])
                .trim_end_matches('.')
        })
        .filter(|word| !word.is_empty())
}

impl Row {
    fn text(&mut self, text: &str) {
        let Some(cell) = self.areas.last_mut() else {
            return;
        };
        for word in words(text) {
            let path = word.split(['#', '?']).next().unwrap_or_default();
            if markdown(path) {
                self.links.push(Link {
                    target: word.to_owned(),
                    ..Link::default()
                });
            } else {
                if !cell.is_empty() {
                    cell.push(' ');
                }
                cell.push_str(word);
            }
        }
    }

    fn finish(mut self) -> Option<Row> {
        if self.links.is_empty() {
            return None;
        }
        for area in &mut self.areas {
            *area = area.trim_matches([' ', '-', '—', '–', '→', '>']).to_owned();
        }
        self.areas.retain(|area| !area.is_empty());
        Some(self)
    }
}

pub fn in_document(file: &str, text: &str) -> Mentions {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS;
    let mut found = Mentions::default();
    let mut rows: Vec<Row> = Vec::new();
    let mut depth = 0;
    let mut first = false;
    let mut saw_paragraph = false;
    let mut link = None;
    let mut code_block = false;
    for event in Parser::new_ext(text, options) {
        match &event {
            Event::Start(Tag::Paragraph) if depth == 0 && !saw_paragraph => {
                first = true;
                saw_paragraph = true;
            }
            Event::End(TagEnd::Paragraph) => first = false,
            Event::Start(Tag::CodeBlock(_)) => code_block = true,
            Event::End(TagEnd::CodeBlock) => code_block = false,
            Event::Start(Tag::TableRow | Tag::Item) => rows.push(Row {
                areas: vec![String::new()],
                links: Vec::new(),
            }),
            Event::Start(Tag::TableCell) => {
                if let Some(row) = rows.last_mut() {
                    row.areas.push(String::new());
                }
            }
            Event::End(TagEnd::TableRow | TagEnd::Item) => {
                found.rows.extend(rows.pop().and_then(Row::finish));
            }
            Event::Start(Tag::Link { dest_url, .. }) if first => {
                found.first.extend(
                    instructions::file_linked(dest_url)
                        .and_then(|to| instructions::path_from(file, &to)),
                );
            }
            Event::Start(Tag::Link { dest_url, .. }) if !rows.is_empty() => {
                link = Some(Link {
                    target: dest_url.to_string(),
                    ..Link::default()
                });
            }
            Event::End(TagEnd::Link) => {
                if let Some(row) = rows.last_mut() {
                    row.links.extend(link.take());
                }
            }
            Event::Code(path) if first => found.first.push(path.to_string()),
            Event::Text(said) | Event::Code(said) if !code_block => {
                if first {
                    found.first.extend(words(said).map(str::to_owned));
                } else if let Some(link) = &mut link {
                    link.label.push_str(said);
                } else if let Some(row) = rows.last_mut() {
                    row.text(said);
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
    found
}
