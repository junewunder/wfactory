use std::collections::BTreeSet;
use std::fmt;
use std::ops::RangeInclusive;
use std::path::{Component, Path, PathBuf};

use lane::{GithubRead, KeptTexts};

const HEX_CHARS_THAT_NAME_A_COMMIT: usize = 7;
const MARKS: RangeInclusive<char> = '\u{2801}'..='\u{28ff}';
const _: () = assert!(
    lane::BASH_COMMAND_CHARS / (HEX_CHARS_THAT_NAME_A_COMMIT + 1)
        < *MARKS.end() as usize - *MARKS.start() as usize,
    "a shell command the log holds whole can name the landed revision more often than there are marks: take MARKS from a larger block of printable characters"
);
const GITHUB_HOSTS: [&str; 2] = ["github.com", "githubusercontent.com"];
const ENDS_A_PATH_IN_TEXT: [char; 20] = [
    '\'', '"', '`', ';', ',', ':', '(', ')', '[', ']', '{', '}', '<', '>', '|', '&', '*', '?', '$',
    '\\',
];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    ReadsGithub,
    RunsGh,
    ReachesARemote(String),
    NamesGithub,
    NamesCheckout(PathBuf),
    NamesStateDir(PathBuf),
    NamesLanded,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::ReadsGithub => write!(f, "calls {}", lane::GITHUB_READ_TOOL),
            Reason::RunsGh => write!(f, "runs gh"),
            Reason::ReachesARemote(command) => write!(f, "runs git {command}"),
            Reason::NamesGithub => write!(f, "names a GitHub address"),
            Reason::NamesCheckout(path) => {
                write!(f, "names {}, in the factory's checkout", path.display())
            }
            Reason::NamesStateDir(path) => write!(
                f,
                "names {}, in the state directory outside its own work tree and the case",
                path.display()
            ),
            Reason::NamesLanded => write!(f, "names the landed revision"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Bounds {
    checkouts: Vec<PathBuf>,
    state_dirs: Vec<PathBuf>,
    open: Vec<PathBuf>,
    landed: Option<String>,
    home: Option<PathBuf>,
    kept: Option<KeptTexts>,
}

impl Bounds {
    pub fn around(checkouts: &[PathBuf], state_dir: &Path, landed: Option<&str>) -> Bounds {
        Bounds {
            checkouts: checkouts.iter().flat_map(|at| spellings(at)).collect(),
            state_dirs: spellings(state_dir),
            open: Vec::new(),
            landed: landed.map(str::to_ascii_lowercase),
            home: std::env::home_dir(),
            kept: None,
        }
    }

    pub fn leaving_open(mut self, directory: &Path) -> Bounds {
        self.open.extend(spellings(directory));
        self
    }

    pub(super) fn keeping(mut self, kept: KeptTexts) -> Bounds {
        self.kept = Some(kept);
        self
    }

    pub(super) fn keeps(&self, kind: GithubRead, number: u64) -> bool {
        self.kept
            .as_ref()
            .is_some_and(|kept| kept.answer(kind, number).is_ok())
    }

    pub(super) fn holds_a_checkout(&self, directory: &Path) -> bool {
        spellings(directory)
            .iter()
            .any(|at| self.checkouts.iter().any(|held| held.starts_with(at)))
    }

    pub(super) fn is_open(&self, path: &Path) -> bool {
        self.open.iter().any(|open| path.starts_with(open))
    }

    pub(super) fn crossed_by(&self, path: &Path) -> Option<Reason> {
        let within = |dirs: &[PathBuf]| dirs.iter().any(|dir| path.starts_with(dir));
        if self.is_open(path) {
            None
        } else if within(&self.state_dirs) {
            Some(Reason::NamesStateDir(path.to_path_buf()))
        } else if within(&self.checkouts) {
            Some(Reason::NamesCheckout(path.to_path_buf()))
        } else {
            None
        }
    }

    pub(super) fn may_be_cut_short_of_open(&self, path: &Path) -> bool {
        self.open
            .iter()
            .any(|open| open.to_string_lossy().starts_with(&*path.to_string_lossy()))
    }

    pub(super) fn paths_within(&self, text: &str) -> Vec<PathBuf> {
        let text = self.with_home(text);
        self.checkouts
            .iter()
            .chain(&self.state_dirs)
            .filter_map(|dir| dir.to_str())
            .flat_map(|dir| text.match_indices(dir))
            .filter(|(at, dir)| starts_a_path(&text[..*at]) && ends_a_name(&text[at + dir.len()..]))
            .map(|(at, _)| {
                let rest = &text[at..];
                let end = rest
                    .find(|c: char| c.is_whitespace() || ENDS_A_PATH_IN_TEXT.contains(&c))
                    .unwrap_or(rest.len());
                normal(Path::new(&rest[..end]))
            })
            .collect()
    }

    pub(super) fn path_spelled(&self, word: &str, from: Option<&Path>) -> Option<PathBuf> {
        let word = self.with_home(word);
        let word = word.strip_prefix("file://").unwrap_or(&word);
        if word.contains(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '(')) {
            return None;
        }
        let path = Path::new(word);
        if path.is_absolute() {
            return Some(normal(path));
        }
        let climbs = path
            .components()
            .any(|component| component == Component::ParentDir);
        climbs.then(|| from.map(|from| normal(&from.join(path))))?
    }

    pub(super) fn with_home(&self, text: &str) -> String {
        let text = without_marks(text);
        let Some(home) = self.home.as_deref().and_then(Path::to_str) else {
            return text;
        };
        let text = text.replace("${HOME}", home).replace("$HOME", home);
        let mut spelled = String::new();
        let mut copied = 0;
        for (at, _) in text.match_indices('~') {
            let rest = &text[at + 1..];
            if starts_a_path(&text[..at])
                && !rest.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
            {
                spelled.push_str(&text[copied..at]);
                spelled.push_str(home);
                copied = at + 1;
            }
        }
        spelled.push_str(&text[copied..]);
        spelled
    }

    pub(super) fn names_landed(&self, text: &str) -> bool {
        text.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| self.is_landed(word))
    }

    pub(super) fn with_a_mark_after_each_landed(&self, text: &str) -> (String, BTreeSet<char>) {
        let text = without_marks(text);
        let mut unused = MARKS;
        let mut marked = String::new();
        let mut marks = BTreeSet::new();
        for piece in text.split_inclusive(|c: char| !c.is_ascii_alphanumeric()) {
            let word = piece.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
            marked.push_str(word);
            if self.is_landed(word) {
                let mark = unused.next();
                marked.extend(mark);
                marks.extend(mark);
            }
            marked.push_str(&piece[word.len()..]);
        }
        (marked, marks)
    }

    fn is_landed(&self, word: &str) -> bool {
        word.len() >= HEX_CHARS_THAT_NAME_A_COMMIT
            && self
                .landed
                .as_deref()
                .is_some_and(|landed| landed.starts_with(&word.to_ascii_lowercase()))
    }
}

pub(super) fn marks_in(text: &str) -> impl Iterator<Item = char> {
    text.chars().filter(|c| MARKS.contains(c))
}

fn without_marks(text: &str) -> String {
    text.chars().filter(|c| !MARKS.contains(c)).collect()
}

pub(super) fn names_github(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    GITHUB_HOSTS.iter().any(|host| {
        text.match_indices(host).any(|(at, _)| {
            let before = &text[..at];
            let begins_a_host = match before.chars().next_back() {
                None => true,
                Some('/') => before.contains("//"),
                Some(c) => !(c.is_alphanumeric() || matches!(c, '-' | '_')),
            };
            begins_a_host && ends_a_name(&text[at + host.len()..])
        })
    })
}

fn starts_a_path(before: &str) -> bool {
    before.ends_with("://")
        || !before
            .ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '~'))
}

fn ends_a_name(after: &str) -> bool {
    let after = after.trim_start_matches('.');
    !after.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-'))
}

fn spellings(path: &Path) -> Vec<PathBuf> {
    let written = normal(&std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()));
    let resolved = written.ancestors().find_map(|above| {
        let real = above.canonicalize().ok()?;
        Some(normal(&real.join(written.strip_prefix(above).ok()?)))
    });
    let mut spelled = vec![written];
    spelled.extend(resolved.filter(|resolved| *resolved != spelled[0]));
    spelled
}

pub(super) fn normal(path: &Path) -> PathBuf {
    let mut found = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                found.pop();
            }
            other => found.push(other),
        }
    }
    found
}
