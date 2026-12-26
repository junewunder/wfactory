use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

#[derive(Default)]
pub struct Row {
    pub names: Vec<String>,
    pub paths: Vec<String>,
    pub links: Vec<String>,
    pub table: bool,
    pub separated: bool,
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

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .map(|word| {
            word.trim_matches(['(', ')', '"', '\'', ',', ':', ';', '!'])
                .trim_end_matches('.')
        })
        .filter(|word| !word.is_empty())
}

impl Row {
    fn word(&mut self, word: &str, code: bool) {
        let path = word.split(['#', '?']).next().unwrap_or_default();
        if markdown(path) {
            self.links.push(word.to_owned());
        } else if code || word.contains('/') {
            self.paths.push(word.to_owned());
        } else if let Some(cell) = self.names.last_mut() {
            if !cell.is_empty() {
                cell.push(' ');
            }
            cell.push_str(word);
        }
    }

    fn text(&mut self, text: &str) {
        self.separated |=
            text.contains([':', '—', '–', '→']) || text.split_whitespace().any(|word| word == "-");
        for (index, part) in text.split(',').enumerate() {
            if index > 0 {
                self.names.push(String::new());
            }
            for word in words(part) {
                self.word(word, false);
            }
        }
    }

    fn finish(mut self) -> Option<Row> {
        if self.links.is_empty() {
            return None;
        }
        for name in &mut self.names {
            *name = name.trim_matches([' ', '-', '—', '–', '→', '>']).to_owned();
        }
        self.names.retain(|name| !name.is_empty());
        (!self.names.is_empty() || !self.paths.is_empty() || self.links.len() > 1).then_some(self)
    }
}

pub fn in_document(text: &str) -> Mentions {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS;
    let mut found = Mentions::default();
    let mut rows: Vec<Row> = Vec::new();
    let mut depth = 0;
    let mut first = false;
    let mut saw_paragraph = false;
    let mut in_link = false;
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
                names: vec![String::new()],
                table: matches!(event, Event::Start(Tag::TableRow)),
                ..Row::default()
            }),
            Event::Start(Tag::TableCell) => {
                if let Some(row) = rows.last_mut() {
                    row.names.push(String::new());
                }
            }
            Event::End(TagEnd::TableRow | TagEnd::Item) => {
                found.rows.extend(rows.pop().and_then(Row::finish));
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                in_link = true;
                if first {
                    found.first.extend(instructions::file_linked(dest_url));
                } else if let Some(row) = rows.last_mut() {
                    row.links.push(dest_url.to_string());
                }
            }
            Event::End(TagEnd::Link) => in_link = false,
            Event::Code(path) if !in_link => {
                if first {
                    found.first.push(path.to_string());
                } else if let Some(row) = rows.last_mut() {
                    row.word(path, true);
                }
            }
            Event::Text(said) if !code_block && !in_link => {
                if first {
                    found.first.extend(
                        words(said)
                            .filter(|word| word.contains('/'))
                            .map(str::to_owned),
                    );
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
