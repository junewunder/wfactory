use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

#[derive(Default)]
pub struct Link {
    pub target: String,
    label: String,
    code: bool,
}

impl Link {
    pub fn path_label(&self) -> Option<&str> {
        (self.code || self.label.contains('/')).then(|| self.label.trim())
    }
}

pub struct Cell {
    pub names: Vec<String>,
    pub paths: Vec<String>,
    leading_paths: usize,
    links: Vec<Link>,
}

#[derive(Default)]
pub struct Row {
    cells: Vec<Cell>,
    column: Option<usize>,
    path_columns: Vec<usize>,
    pub table: bool,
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

impl Cell {
    pub fn only_names(&self) -> bool {
        !self.names.is_empty() && self.paths.is_empty() && self.links.is_empty()
    }

    pub fn has_folder_link(&self) -> bool {
        self.links.iter().any(|link| {
            instructions::file_linked(&link.target).is_some_and(|path| path.ends_with('/'))
        })
    }

    fn word(&mut self, word: &str, code: bool) {
        let path = word.split(['#', '?']).next().unwrap_or_default();
        if markdown(path) {
            self.links.push(Link {
                target: word.to_owned(),
                ..Link::default()
            });
        } else if code || word.contains('/') {
            if self.links.is_empty() && self.names.iter().all(String::is_empty) {
                self.leading_paths += 1;
            }
            self.paths.push(word.to_owned());
        } else if let Some(name) = self.names.last_mut() {
            if !name.is_empty() {
                name.push(' ');
            }
            name.push_str(word);
        }
    }

    fn text(&mut self, text: &str) {
        for (index, part) in text.split(',').enumerate() {
            if index > 0 {
                self.names.push(String::new());
            }
            for word in words(part) {
                self.word(word, false);
            }
        }
    }
}

impl Row {
    fn start_cell(&mut self) {
        self.cells.push(Cell {
            names: vec![String::new()],
            paths: Vec::new(),
            leading_paths: 0,
            links: Vec::new(),
        });
    }

    fn text(&mut self, text: &str) {
        let mut rest = text;
        if !self.table
            && let [area] = self.cells.as_mut_slice()
            && let Some((before, after)) = separator(text)
        {
            area.text(before);
            self.column = Some(0);
            self.start_cell();
            rest = after;
        }
        if let Some(cell) = self.cells.last_mut() {
            cell.text(rest);
        }
    }

    fn columns(&self) -> (Option<usize>, Vec<usize>) {
        let mut area = None;
        let mut paths = Vec::new();
        for (index, cell) in self.cells.iter().enumerate() {
            for name in &cell.names {
                match name.to_ascii_lowercase().as_str() {
                    "path" | "paths" | "folder" | "directory" => paths.push(index),
                    "area" | "areas" | "folders" | "directories" => {}
                    _ => continue,
                }
                area.get_or_insert(index);
                break;
            }
        }
        (area, paths)
    }

    pub fn links(&self) -> impl Iterator<Item = &Link> {
        self.cells.iter().flat_map(|cell| &cell.links)
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.cells
            .iter()
            .flat_map(|cell| &cell.paths)
            .map(String::as_str)
    }

    pub fn explicit_paths(&self) -> impl Iterator<Item = &str> {
        let columns = self.path_columns.iter().filter_map(|&i| self.cells.get(i));
        let after_separator = self.cells.get(1).filter(|_| !self.table);
        columns
            .flat_map(|cell| &cell.paths)
            .chain(
                after_separator
                    .into_iter()
                    .flat_map(|cell| &cell.paths[..cell.leading_paths]),
            )
            .map(String::as_str)
    }

    pub fn area(&self) -> Option<&Cell> {
        if let Some(column) = self.column {
            return self.cells.get(column);
        }
        if !self.table {
            return None;
        }
        for cell in &self.cells {
            if !cell.paths.is_empty() || !cell.names.is_empty() || cell.has_folder_link() {
                return Some(cell);
            }
            if !cell.links.is_empty() {
                break;
            }
        }
        None
    }

    fn finish(mut self) -> Option<Row> {
        self.links().next()?;
        for cell in &mut self.cells {
            cell.names.retain(|name| !name.is_empty());
        }
        Some(self)
    }
}

fn separator(text: &str) -> Option<(&str, &str)> {
    text.match_indices([':', '—', '–', '→', '-'])
        .find_map(|(at, mark)| {
            let before = &text[..at];
            let after = &text[at + mark.len()..];
            let standalone = (before.is_empty() || before.ends_with(char::is_whitespace))
                && (after.is_empty() || after.starts_with(char::is_whitespace));
            (mark != "-" || standalone).then_some((before, after))
        })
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
    let mut link = None;
    let mut column = None;
    let mut path_columns = Vec::new();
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
            Event::Start(Tag::TableHead | Tag::TableRow) => rows.push(Row {
                table: true,
                column,
                path_columns: path_columns.clone(),
                ..Row::default()
            }),
            Event::End(TagEnd::TableHead) => {
                (column, path_columns) = rows.pop().map(|head| head.columns()).unwrap_or_default();
            }
            Event::Start(Tag::Item) => {
                let mut row = Row::default();
                row.start_cell();
                rows.push(row);
            }
            Event::Start(Tag::TableCell) => {
                if let Some(row) = rows.last_mut() {
                    row.start_cell();
                }
            }
            Event::End(TagEnd::TableRow | TagEnd::Item) => {
                found.rows.extend(rows.pop().and_then(Row::finish));
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                link = Some(Link {
                    target: dest_url.to_string(),
                    ..Link::default()
                });
                if first {
                    found.first.extend(instructions::file_linked(dest_url));
                }
            }
            Event::End(TagEnd::Link) => {
                let cell = rows.last_mut().and_then(|row| row.cells.last_mut());
                if let (Some(cell), Some(link)) = (cell, link.take()) {
                    cell.links.push(link);
                }
            }
            Event::Code(path) => {
                if let Some(link) = &mut link {
                    link.label.push_str(path);
                    link.code = true;
                } else if first {
                    found.first.push(path.to_string());
                } else if let Some(cell) = rows.last_mut().and_then(|row| row.cells.last_mut()) {
                    cell.word(path, true);
                }
            }
            Event::Text(said) if !code_block => {
                if let Some(link) = &mut link {
                    link.label.push_str(said);
                } else if first {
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
