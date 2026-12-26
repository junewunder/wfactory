use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

use super::through::{FILLED_IN_LATER, file_given_to_a_shell, file_given_to_python};
use super::written::shell_calls_of_python;
use super::{Ran, SHELLS, interpreter_run_by, program_named};

pub(super) const DEEPEST_FILE_READ: usize = 3;
pub(super) const MOST_FILES_IN_A_CALL: usize = 64;
const LONGEST_FILE_READ: u64 = 64 * 1024;
pub(super) const READS_INTO_THIS_SHELL: [&str; 2] = [".", "source"];
const HOME: [&str; 3] = ["~", "$HOME", "${HOME}"];
const HOLDS_ITS_PLACE: [char; 2] = ['$', '`'];
const RUNS_A_COMMAND: [&str; 2] = ["$(", "`"];
const NAMES_ANY_FILE: [&str; 2] = [FILLED_IN_LATER, "\0"];
const NAMES_WHAT_IS_THERE: [&str; 3] = ["*", "?", "~"];
const PROGRAMS_OF_THE_SYSTEM: [&str; 4] = ["/bin/", "/sbin/", "/usr/bin/", "/usr/sbin/"];
const PYTHON: &str = "python";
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileRun {
    pub(super) word: String,
    language: Language,
    pub(super) in_this_shell: bool,
}

impl FileRun {
    pub(super) fn by(ran: &Ran, typed: &str) -> Option<FileRun> {
        let split =
            std::iter::once(typed).chain(ran.args_as_sh_splits_them.iter().map(String::as_str));
        let words = with_commands_whole(split);
        let (typed, args) = words.split_first()?;
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let of = |word: &str, language| FileRun {
            word: word.to_owned(),
            language,
            in_this_shell: false,
        };
        if READS_INTO_THIS_SHELL.contains(&typed.as_str()) {
            return Some(FileRun {
                in_this_shell: true,
                ..of(args.first()?, Language::Shell)
            });
        }
        if let Some(file) = file_given_to_a_shell(ran, &args) {
            return Some(of(file, Language::Shell));
        }
        if is_python(&ran.program) {
            return file_given_to_python(&args).map(|file| of(file, Language::Python));
        }
        let is_named_by_its_path = (typed.contains('/') || typed.contains(HOLDS_ITS_PLACE))
            && !SHELLS.contains(&ran.program.as_str())
            && !PROGRAMS_OF_THE_SYSTEM
                .iter()
                .any(|folder| typed.starts_with(folder));
        is_named_by_its_path.then(|| of(typed, Language::AsItsFirstLineSays))
    }

    fn language_in(&self, text: &str) -> Option<Language> {
        match self.language {
            Language::AsItsFirstLineSays => language_of(text),
            told => Some(told),
        }
    }

    pub(super) fn is_in_shell(&self, text: &str) -> bool {
        self.language_in(text) == Some(Language::Shell)
    }

    pub(super) fn shell_text(&self, text: &str) -> Option<String> {
        Some(match self.language_in(text)? {
            Language::Python => shell_calls_of_python(text),
            Language::Shell | Language::AsItsFirstLineSays => text.to_owned(),
        })
    }
}

fn is_python(program: &str) -> bool {
    interpreter_run_by(program).is_some_and(|(interpreter, _)| interpreter == PYTHON)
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum FileNamed {
    At(PathBuf),
    AsRead(PathBuf),
}

impl FileNamed {
    pub(super) fn by(
        word: &str,
        folder: Option<&Path>,
        on_disk: impl Fn(&Path) -> PathBuf,
    ) -> Option<FileNamed> {
        let below_home = HOME
            .iter()
            .filter_map(|home| word.strip_prefix(home))
            .find_map(|rest| rest.strip_prefix('/'));
        let rest = below_home.unwrap_or(word);
        let has = |marks: &[&str]| marks.iter().any(|mark| rest.contains(mark));
        let is_known_only_when_it_runs = rest.contains(HOLDS_ITS_PLACE);
        if rest.is_empty()
            || has(&NAMES_ANY_FILE)
            || (!is_known_only_when_it_runs && has(&NAMES_WHAT_IS_THERE))
        {
            return None;
        }
        let home = std::env::home_dir().filter(|_| below_home.is_some());
        let from = home.as_deref().or(folder);
        if is_known_only_when_it_runs {
            let rest = rest.split_whitespace().collect::<Vec<_>>().join(" ");
            return Some(FileNamed::AsRead(match from {
                Some(from) if !rest.starts_with(HOLDS_ITS_PLACE) => on_disk(&from.join(rest)),
                _ => PathBuf::from(rest),
            }));
        }
        let rest = Path::new(rest);
        Some(match from {
            Some(from) => FileNamed::At(on_disk(&from.join(rest))),
            None if rest.is_absolute() => FileNamed::At(on_disk(rest)),
            None => FileNamed::AsRead(
                rest.components()
                    .filter(|part| *part != Component::CurDir)
                    .collect(),
            ),
        })
    }

    pub(super) fn path(&self) -> &Path {
        match self {
            FileNamed::At(path) | FileNamed::AsRead(path) => path,
        }
    }

    pub(super) fn on_disk(&self) -> Option<&Path> {
        match self {
            FileNamed::At(path) => Some(path),
            FileNamed::AsRead(_) => None,
        }
    }

    pub(super) fn may_be_another_file_each_time(&self) -> bool {
        self.on_disk().is_none() && runs_a_command(&self.path().to_string_lossy())
    }
}

fn runs_a_command(word: &str) -> bool {
    RUNS_A_COMMAND.iter().any(|begins| word.contains(begins))
}

pub(super) fn with_commands_whole<'a>(split: impl Iterator<Item = &'a str>) -> Vec<String> {
    let is_left_open = |word: &str| {
        runs_a_command(word)
            && (word.matches('(').count() > word.matches(')').count()
                || word.matches('`').count() % 2 == 1)
    };
    let mut words: Vec<String> = Vec::new();
    for piece in split {
        match words.last_mut() {
            Some(before) if is_left_open(before) => {
                before.push(' ');
                before.push_str(piece);
            }
            _ => words.push(piece.to_owned()),
        }
    }
    words
}

#[derive(Debug, Clone, Default)]
pub(super) struct TextWritten {
    pub(super) text: String,
    pub(super) is_whole: bool,
    pub(super) starts_anew: bool,
}

impl TextWritten {
    pub(super) fn whole(text: &str) -> TextWritten {
        TextWritten {
            text: text.to_owned(),
            is_whole: true,
            starts_anew: true,
        }
    }

    pub(super) fn then(mut self, text: Option<&str>) -> TextWritten {
        let Some(text) = text else {
            self.is_whole = false;
            return self;
        };
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
        self.text.push_str(text);
        self
    }
}

pub(super) fn first_lines(text: &str, lines: usize) -> String {
    text.split_inclusive('\n').take(lines).collect()
}
