const TEXT_MARKS: [&str; 4] = ["\"\"\"", "'''", "\"", "'"];

#[derive(Default)]
struct OpenValue {
    brackets: usize,
    text_mark: Option<&'static str>,
}

pub(crate) fn entry_lines(text: &str) -> Vec<usize> {
    let mut open = OpenValue::default();
    let mut entry = 0;
    let lines = text.lines().enumerate().map(|(index, line)| {
        let line = line.trim();
        if open.is_open() {
            open.read(line);
        } else {
            entry = index + 1;
            let is_entry = !line.starts_with(['[', '#']);
            if let Some((_, value)) = line.split_once('=').filter(|_| is_entry) {
                open.read(value.trim_start());
            }
        }
        entry
    });
    lines.collect()
}

impl OpenValue {
    fn is_open(&self) -> bool {
        self.brackets > 0 || self.text_mark.is_some()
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
            '[' | '{' => self.brackets += 1,
            ']' | '}' => self.brackets = self.brackets.saturating_sub(1),
            _ => {}
        }
        after_first
    }
}
