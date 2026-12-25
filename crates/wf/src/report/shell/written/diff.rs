use super::NO_FILE;

const BEGINS_A_GIT_DIFF: &str = "diff --git ";
const RENAMED_FROM: &str = "rename from ";
const RENAMES: [&str; 3] = [RENAMED_FROM, "rename to ", "copy to "];
const DELETES: &str = "deleted file mode ";
const ENDS_A_CONTEXT_RANGE: &str = " ----";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Strip {
    Leading(usize),
    AllFolders,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Changed {
    pub(super) path: String,
    pub(super) is_from_git: bool,
    pub(super) is_removed: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Read {
    pub(super) files: Vec<Changed>,
    pub(super) something_not_named: bool,
}

#[derive(Default)]
struct LeftInTheHunk {
    before: usize,
    after: usize,
}

impl LeftInTheHunk {
    fn announced_by(line: &str) -> Option<LeftInTheHunk> {
        let ranges = line.strip_prefix("@@ -")?.split(" @@").next()?;
        let (before, after) = ranges.split_once(" +")?;
        let lines = |range: &str| match range.split_once(',') {
            Some((_, count)) => count.parse().ok(),
            None => Some(1),
        };
        Some(LeftInTheHunk {
            before: lines(before)?,
            after: lines(after)?,
        })
    }

    fn takes(&mut self, line: &str) -> bool {
        if self.before == 0 && self.after == 0 {
            return false;
        }
        let (before, after) = match line.chars().next() {
            None | Some(' ' | '\t') => (1, 1),
            Some('-') => (1, 0),
            Some('+') => (0, 1),
            Some('\\') => (0, 0),
            Some(_) => {
                *self = LeftInTheHunk::default();
                return false;
            }
        };
        self.before = self.before.saturating_sub(before);
        self.after = self.after.saturating_sub(after);
        true
    }
}

struct Reader {
    strip: Strip,
    is_from_git: bool,
    only_in_the_header: Option<String>,
    header_deletes: bool,
    before: Option<String>,
    read: Read,
}

pub(super) fn read(text: &str, strip: Strip) -> Read {
    let mut reader = Reader {
        strip,
        is_from_git: false,
        only_in_the_header: None,
        header_deletes: false,
        before: None,
        read: Read::default(),
    };
    let mut left = LeftInTheHunk::default();
    for line in text.lines() {
        if left.takes(line) {
            continue;
        }
        if let Some(hunk) = LeftInTheHunk::announced_by(line) {
            left = hunk;
        } else {
            reader.header(line);
        }
    }
    reader.ends_a_file();
    reader.read
}

impl Reader {
    fn header(&mut self, line: &str) {
        if let Some(names) = line.strip_prefix(BEGINS_A_GIT_DIFF) {
            self.ends_a_file();
            self.is_from_git = true;
            self.header_deletes = false;
            self.only_in_the_header = Some(name_said_twice(names).unwrap_or_default());
        } else if line.starts_with(DELETES) {
            self.header_deletes = true;
        } else if let Some(name) = RENAMES.iter().find_map(|start| line.strip_prefix(start)) {
            self.only_in_the_header = None;
            let stripped = match self.strip {
                Strip::Leading(count) => Strip::Leading(count.saturating_sub(1)),
                Strip::AllFolders => Strip::AllFolders,
            };
            self.put(name, stripped, line.starts_with(RENAMED_FROM));
        } else if let Some(name) = line.strip_prefix("--- ") {
            if name.ends_with(ENDS_A_CONTEXT_RANGE) {
                return;
            }
            self.ends_the_names();
            self.before = Some(name.to_owned());
        } else if let Some(after) = line.strip_prefix("+++ ") {
            let before = self.before.take();
            self.only_in_the_header = None;
            let is_removed = name_in(after) == NO_FILE;
            match before {
                Some(before) if is_removed => self.put(&before, self.strip, true),
                _ => self.put(after, self.strip, false),
            }
        }
    }

    fn ends_the_names(&mut self) {
        if let Some(before) = self.before.take() {
            self.only_in_the_header = None;
            self.put(&before, self.strip, false);
        }
    }

    fn ends_a_file(&mut self) {
        self.ends_the_names();
        if let Some(name) = self.only_in_the_header.take() {
            self.put(&name, self.strip, self.header_deletes);
        }
        self.is_from_git = false;
    }

    fn put(&mut self, name: &str, strip: Strip, is_removed: bool) {
        let name = name_in(name);
        if name == NO_FILE {
            return;
        }
        let path = match strip {
            _ if name.starts_with('"') || name.is_empty() => None,
            Strip::AllFolders => name.rsplit('/').next(),
            Strip::Leading(count) => (0..count).try_fold(name, |rest, _| {
                rest.split_once('/')
                    .map(|(_, below)| below.trim_start_matches('/'))
            }),
        };
        let Some(path) = path.filter(|path| !path.is_empty()) else {
            self.read.something_not_named = true;
            return;
        };
        let changed = Changed {
            path: path.to_owned(),
            is_from_git: self.is_from_git,
            is_removed,
        };
        if !self.read.files.contains(&changed) {
            self.read.files.push(changed);
        }
    }
}

fn name_in(written: &str) -> &str {
    written.split('\t').next().unwrap_or_default().trim_end()
}

fn name_said_twice(names: &str) -> Option<String> {
    let names = names.trim_end();
    let (before, after) = (
        names.get(..names.len() / 2)?,
        names.get(names.len() / 2 + 1..)?,
    );
    let below = |name: &str| name.split_once('/').map(|(_, below)| below.to_owned());
    (below(before)? == below(after)?).then(|| after.to_owned())
}
