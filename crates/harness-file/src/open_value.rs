use std::collections::BTreeSet;

const TEXT_MARKS: [&str; 4] = ["\"\"\"", "'''", "\"", "'"];

#[derive(Default)]
struct OpenValue {
    ends: Vec<char>,
    text_mark: Option<&'static str>,
}

pub(crate) struct Entries {
    lines: Vec<usize>,
    pub(crate) headers: BTreeSet<usize>,
    pub(crate) missing_end: String,
}

impl Entries {
    pub(crate) fn of(text: &str) -> Entries {
        let mut open = OpenValue::default();
        let mut entry = 0;
        let mut headers = BTreeSet::new();
        let lines = text.lines().enumerate().map(|(index, line)| {
            let line = line.trim();
            if open.is_open() {
                open.read(line);
            } else {
                entry = index + 1;
                if line.starts_with('[') {
                    headers.insert(entry);
                }
                let is_entry = !line.starts_with(['[', '#']);
                if let Some((_, value)) = line.split_once('=').filter(|_| is_entry) {
                    open.read(value.trim_start());
                }
            }
            entry
        });
        let lines = lines.collect();
        let text_mark = open.text_mark.unwrap_or_default().chars();
        Entries {
            lines,
            headers,
            missing_end: text_mark.chain(open.ends.into_iter().rev()).collect(),
        }
    }

    pub(crate) fn line_of(&self, line: usize) -> usize {
        let index = line.checked_sub(1);
        let entry = index.and_then(|index| self.lines.get(index));
        entry.copied().unwrap_or(line)
    }
}

pub(crate) fn open_text(line: &str) -> &'static str {
    let mut open = OpenValue::default();
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        rest = open.read_one(first, rest);
    }
    open.text_mark.unwrap_or_default()
}

pub(crate) fn without_comment(line: &str) -> &str {
    let mut open = OpenValue::default();
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        if first == '#' && open.text_mark.is_none() {
            break;
        }
        rest = open.read_one(first, rest);
    }
    line[..line.len() - rest.len()].trim_end()
}

impl OpenValue {
    fn is_open(&self) -> bool {
        !self.ends.is_empty() || self.text_mark.is_some()
    }

    fn read(&mut self, line: &str) {
        let mut rest = line;
        while let Some(first) = rest.chars().next() {
            rest = self.read_one(first, rest);
            if !self.is_open() {
                return;
            }
        }
        self.text_mark = self.text_mark.filter(|mark| mark.len() > 1);
    }

    fn read_one<'l>(&mut self, first: char, rest: &'l str) -> &'l str {
        let after_first = &rest[first.len_utf8()..];
        if let Some(mark) = self.text_mark {
            if first == '\\' && mark.starts_with('"') {
                let mut after = after_first.chars();
                after.next();
                return after.as_str();
            }
            let Some(after) = rest.strip_prefix(mark) else {
                return after_first;
            };
            self.text_mark = None;
            return after;
        }
        if let Some(mark) = TEXT_MARKS.into_iter().find(|mark| rest.starts_with(mark)) {
            self.text_mark = Some(mark);
            return &rest[mark.len()..];
        }
        match first {
            '#' => return "",
            '[' => self.ends.push(']'),
            '{' => self.ends.push('}'),
            _ if self.ends.last() == Some(&first) => {
                self.ends.pop();
            }
            _ => {}
        }
        after_first
    }
}
