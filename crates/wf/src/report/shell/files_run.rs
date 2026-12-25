use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

use super::through::{FILLED_IN_LATER, file_given_to_a_shell};
use super::written::shell_calls_of_python;
use super::{Ran, SHELLS, interpreter_run_by, program_named};

pub(super) const DEEPEST_FILE_READ: usize = 3;
pub(super) const MOST_FILES_IN_A_CALL: usize = 64;
const LONGEST_FILE_READ: u64 = 64 * 1024;
const FOLDER_UNKNOWN: &str = "/\u{2}";
const READS_INTO_THIS_SHELL: [&str; 2] = [".", "source"];
const HOME: [&str; 3] = ["~", "$HOME", "${HOME}"];
const FILLED_IN_BY_THE_SHELL: [&str; 7] = ["$", "`", "*", "?", "~", FILLED_IN_LATER, "\0"];
const PROGRAMS_OF_THE_SYSTEM: [&str; 4] = ["/bin/", "/sbin/", "/usr/bin/", "/usr/sbin/"];
const PYTHON: &str = "python";
const PYTHON_FLAGS_WITH_A_VALUE: [&str; 3] = ["-W", "-X", "--check-hash-based-pycs"];
const SHEBANG: &str = "#!";
const ENV: &str = "env";

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub(crate) enum NotRead {
    Missing,
    Unreadable,
    Binary,
    TooLarge,
    TooDeep,
    TooMany,
    WrittenInAWayNotFollowed,
}

#[derive(Debug, Default)]
pub(crate) struct Scripts(Mutex<Seen>);

#[derive(Debug, Default)]
struct Seen {
    on_disk: HashMap<PathBuf, Result<Arc<str>, NotRead>>,
    committed: HashMap<PathBuf, Option<String>>,
    not_read: BTreeMap<PathBuf, NotRead>,
}

impl Scripts {
    fn with<T>(&self, act: impl FnOnce(&mut Seen) -> T) -> T {
        act(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn on_disk(&self, file: &Path) -> Result<Arc<str>, NotRead> {
        self.with(|seen| {
            seen.on_disk
                .entry(file.to_path_buf())
                .or_insert_with(|| read(file))
                .clone()
        })
    }

    pub(super) fn is_as_committed(&self, file: &Path, text: &str) -> bool {
        self.with(|seen| {
            seen.committed
                .entry(file.to_path_buf())
                .or_insert_with(|| committed(file))
                .as_ref()
                .is_some_and(|committed| *committed == with_plain_line_ends(text))
        })
    }

    pub(super) fn not_read(&self, file: &Path, why: NotRead) {
        self.with(|seen| seen.not_read.insert(file.to_path_buf(), why));
    }

    pub(crate) fn left_unread(&self) -> Vec<(PathBuf, NotRead)> {
        let Ok(seen) = self.0.try_lock() else {
            return Vec::new();
        };
        seen.not_read
            .iter()
            .map(|(file, why)| (file.clone(), *why))
            .collect()
    }
}

pub(super) fn as_a_script(text: &str) -> Result<(), NotRead> {
    if text.len() as u64 > LONGEST_FILE_READ {
        Err(NotRead::TooLarge)
    } else if text.contains('\0') {
        Err(NotRead::Binary)
    } else {
        Ok(())
    }
}

fn read(file: &Path) -> Result<Arc<str>, NotRead> {
    let unreadable = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => NotRead::Missing,
        _ => NotRead::Unreadable,
    };
    let there = file.metadata().map_err(unreadable)?;
    if !there.is_file() {
        return Err(NotRead::Unreadable);
    }
    if there.len() > LONGEST_FILE_READ {
        return Err(NotRead::TooLarge);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .and_then(|open| open.take(LONGEST_FILE_READ + 1).read_to_end(&mut bytes))
        .map_err(unreadable)?;
    let text = String::from_utf8_lossy(&bytes);
    as_a_script(&text)?;
    Ok(Arc::from(text.as_ref()))
}

fn with_plain_line_ends(text: &str) -> String {
    text.replace("\r\n", "\n")
}

fn committed(file: &Path) -> Option<String> {
    let file = file.canonicalize().ok()?;
    let folder = file.parent()?;
    folder
        .ancestors()
        .find(|above| above.join(".git").exists())?;
    let mut git = Command::new("git");
    for variable in proof::POINTS_GIT_ELSEWHERE {
        git.env_remove(variable);
    }
    let output = git
        .args(["--no-optional-locks", "cat-file", "blob"])
        .arg(format!("HEAD:./{}", file.file_name()?.to_str()?))
        .current_dir(folder)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| with_plain_line_ends(&String::from_utf8_lossy(&output.stdout)))
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) enum FilesRun<'s> {
    #[default]
    NotOpened,
    WrittenByTheCall,
    OnDisk(&'s Scripts),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UpTo {
    pub(crate) script: usize,
    pub(crate) lines: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ScriptRun {
    pub(crate) file: PathBuf,
    pub(crate) lines: usize,
    pub(crate) in_shell: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Language {
    Shell,
    Python,
    AsItsFirstLineSays,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FileRun<'a> {
    pub(super) word: &'a str,
    language: Language,
    pub(super) in_this_shell: bool,
}

impl<'a> FileRun<'a> {
    pub(super) fn by(ran: &'a Ran, typed: &'a str) -> Option<FileRun<'a>> {
        let of = |word, language| FileRun {
            word,
            language,
            in_this_shell: false,
        };
        if READS_INTO_THIS_SHELL.contains(&typed) {
            return Some(FileRun {
                in_this_shell: true,
                ..of(ran.args_as_sh_splits_them.first()?, Language::Shell)
            });
        }
        if let Some(file) = file_given_to_a_shell(ran) {
            return Some(of(file, Language::Shell));
        }
        if is_python(&ran.program) {
            return file_given_to_python(ran).map(|file| of(file, Language::Python));
        }
        let is_named_by_its_path = typed.contains('/')
            && !SHELLS.contains(&ran.program.as_str())
            && !PROGRAMS_OF_THE_SYSTEM
                .iter()
                .any(|folder| typed.starts_with(folder));
        is_named_by_its_path.then(|| of(typed, Language::AsItsFirstLineSays))
    }

    pub(super) fn shell_text(&self, text: &str) -> Option<String> {
        let language = match self.language {
            Language::AsItsFirstLineSays => language_of(text)?,
            told => told,
        };
        Some(match language {
            Language::Python => shell_calls_of_python(text),
            Language::Shell | Language::AsItsFirstLineSays => text.to_owned(),
        })
    }
}

fn is_python(program: &str) -> bool {
    interpreter_run_by(program).is_some_and(|(interpreter, _)| interpreter == PYTHON)
}

fn file_given_to_python(ran: &Ran) -> Option<&str> {
    let mut words = ran.args_as_sh_splits_them.iter().map(String::as_str);
    while let Some(word) = words.next() {
        if PYTHON_FLAGS_WITH_A_VALUE.contains(&word) {
            words.next();
        } else if !word.starts_with('-') {
            return Some(word);
        } else if word == "-" || (!word.starts_with("--") && word.contains(['c', 'm'])) {
            return None;
        }
    }
    None
}

fn language_of(text: &str) -> Option<Language> {
    let Some(shebang) = text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix(SHEBANG))
    else {
        return Some(Language::Shell);
    };
    let program = shebang
        .split_whitespace()
        .map(program_named)
        .find(|word| word != ENV && !word.starts_with('-') && !word.contains('='))?;
    if SHELLS.contains(&program.as_str()) {
        Some(Language::Shell)
    } else {
        is_python(&program).then_some(Language::Python)
    }
}

pub(super) fn place_of(word: &str, folder: Option<&Path>) -> Option<PathBuf> {
    let below_home = HOME
        .iter()
        .filter_map(|home| word.strip_prefix(home))
        .find_map(|rest| rest.strip_prefix('/'));
    let rest = below_home.unwrap_or(word);
    let is_known_only_when_it_runs = FILLED_IN_BY_THE_SHELL
        .iter()
        .any(|filled_in| rest.contains(filled_in));
    if rest.is_empty() || is_known_only_when_it_runs {
        return None;
    }
    let home = std::env::home_dir().filter(|_| below_home.is_some());
    let from = home
        .as_deref()
        .or(folder)
        .unwrap_or(Path::new(FOLDER_UNKNOWN));
    Some(super::normal(&from.join(rest)))
}

pub(super) fn is_in_a_known_folder(file: &Path) -> bool {
    !file.starts_with(FOLDER_UNKNOWN)
}

pub(super) fn first_lines(text: &str, lines: usize) -> String {
    text.split_inclusive('\n').take(lines).collect()
}
