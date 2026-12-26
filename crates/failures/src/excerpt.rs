pub const MESSAGE_LINES: usize = 12;
pub const MESSAGE_LINE_CHARS: usize = 400;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Excerpt(Vec<String>);

impl Excerpt {
    pub fn push(&mut self, line: &str) {
        let line = line.trim_end();
        if line.is_empty() || self.0.len() == MESSAGE_LINES {
            return;
        }
        let mut chars = line.chars();
        let mut kept: String = chars.by_ref().take(MESSAGE_LINE_CHARS).collect();
        if chars.next().is_some() {
            kept.push('…');
        }
        self.0.push(kept);
    }

    pub fn extend(&mut self, more: Excerpt) {
        for line in more.0 {
            self.push(&line);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn into_lines(self) -> Vec<String> {
        self.0
    }
}
