mod diff;
mod script;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::git::{GIT, GitWords};
use super::options::{Options, Words, the_shell_changes};
use super::reading::{
    Found, Opened, Place, RanIn, Sight, Walked, is_named_in_full, walk_telling_its_folder,
    walk_with,
};
use super::scope::{self, Input, Scope};
use super::through::{FILLED_IN_LATER, only_passes_its_input_on};
use super::{Ran, interpreter_of_its_input, normal};
use crate::hook::codex;
use diff::{Applied, Strip};
use script::Target;
pub(super) use script::shell_calls_of_python;

const DEVICES: &str = "/dev/";
const MEMORY_THAT_HOLDS_FILES: &str = "/dev/shm/";
const NO_FILE: &str = "/dev/null";
const STANDARD_INPUT: [&str; 2] = ["-", "/dev/stdin"];
const ONLY_TELLS: [&str; 2] = ["--help", "--version"];
const APPLIES_AN_ENVELOPE: [&str; 2] = [codex::PATCH, "applypatch"];
pub(super) const WHERE_THE_CALL_STARTS: &str = "/\u{1}";
const IN_PLACE: &str = "in-place";
pub(super) const HOME: [&str; 3] = ["~", "$HOME", "${HOME}"];

const TEE: Options = Options(&["append/a", "ignore-interrupts/i", "/p", "output-error?"]);
const RM: Options = Options(&[
    "force/f",
    "/i",
    "/I",
    "interactive?",
    "one-file-system/x",
    "preserve-root?",
    "recursive/r",
    "/R",
    "dir/d",
    "verbose/v",
    "/P",
]);
const UNLINK: Options = Options(&[]);
const TRUNCATE: Options = Options(&["no-create/c", "io-blocks/o", "reference/r=", "size/s="]);
const TOUCH: Options = Options(&[
    "/a",
    "no-create/c",
    "date/d=",
    "/f",
    "no-dereference/h",
    "/m",
    "reference/r=",
    "/t=",
    "time=",
]);
const COPIES: Options = Options(&[
    "archive/a",
    "attributes-only",
    "backup?",
    "/b",
    "/c",
    "compare/C",
    "context?",
    "copy-contents",
    "debug",
    "dereference/L",
    "/d",
    "exchange",
    "force/f",
    "/H",
    "interactive/i",
    "keep-directory-symlink",
    "link/l",
    "no-clobber/n",
    "no-copy",
    "no-dereference/P",
    "no-target-directory/T",
    "one-file-system/x",
    "/p",
    "parents",
    "preserve?",
    "no-preserve=",
    "recursive/r",
    "/R",
    "reflink?",
    "remove-destination",
    "sparse=",
    "strip-trailing-slashes",
    "suffix/S=",
    "symbolic-link/s",
    "target-directory/t=",
    "update?",
    "/u",
    "verbose/v",
    "/X",
    "/Z",
]);
const INSTALL: Options = Options(&[
    "backup?",
    "/b",
    "/c",
    "compare/C",
    "context?",
    "debug",
    "directory/d",
    "/D",
    "group/g=",
    "mode/m=",
    "owner/o=",
    "preserve-context",
    "preserve-timestamps/p",
    "strip/s",
    "strip-program=",
    "suffix/S=",
    "target-directory/t=",
    "no-target-directory/T",
    "verbose/v",
    "/Z",
]);
const SED: Options = Options(&[
    "quiet/n",
    "silent",
    "debug",
    "expression/e=",
    "file/f=",
    "in-place/i?",
    "line-length/l=",
    "posix",
    "regexp-extended/E",
    "/r",
    "separate/s",
    "sandbox",
    "unbuffered/u",
    "null-data/z",
    "zero-terminated",
    "follow-symlinks",
    "binary/b",
]);
const PERL: Options = Options(&[
    "/e=", "/E=", "/I=", "/i?", "/M?", "/m?", "/F?", "/d?", "/D?", "/x?", "/C?", "/V?", "/a", "/c",
    "/f", "/g", "/h", "/l", "/n", "/p", "/s", "/S", "/t", "/T", "/u", "/U", "/v", "/w", "/W", "/X",
    "/0", "/1", "/2", "/3", "/4", "/5", "/6", "/7",
]);
const PATCH: Options = Options(&[
    "strip/p=",
    "input/i=",
    "output/o=",
    "directory/d=",
    "reject-file/r=",
    "reject-format=",
    "read-only=",
    "quoting-style=",
    "reverse/R",
    "forward/N",
    "force/f",
    "batch/t",
    "silent/s",
    "quiet",
    "dry-run",
    "check/C",
    "remove-empty-files/E",
    "backup/b",
    "backup-if-mismatch",
    "no-backup-if-mismatch",
    "prefix/B=",
    "suffix/z=",
    "version-control/V=",
    "basename-prefix/Y=",
    "ignore-whitespace/l",
    "fuzz/F=",
    "merge?",
    "unified/u",
    "context/c",
    "normal/n",
    "ed/e",
    "verbose",
    "binary",
    "posix",
    "get/g=",
    "ifdef/D=",
    "set-time/T",
    "set-utc/Z",
    "follow-symlinks",
]);
const GIT_MV: Options = Options(&["verbose/v", "force/f", "/k", "dry-run/n", "sparse"]);
const GIT_RM: Options = Options(&[
    "dry-run/n",
    "quiet/q",
    "cached",
    "ignore-unmatch",
    "/r",
    "force/f",
    "sparse",
    "pathspec-from-file=",
    "pathspec-file-nul",
]);
const GIT_APPLY: Options = Options(&[
    "exclude=",
    "include=",
    "/p=",
    "no-add",
    "stat",
    "numstat",
    "summary",
    "check",
    "index",
    "intent-to-add/N",
    "cached",
    "3way/3",
    "ours",
    "theirs",
    "union",
    "build-fake-ancestor=",
    "apply",
    "/z",
    "/C=",
    "unidiff-zero",
    "whitespace=",
    "ignore-space-change",
    "ignore-whitespace",
    "inaccurate-eof",
    "verbose/v",
    "quiet/q",
    "recount",
    "directory=",
    "reject",
    "reverse/R",
    "unsafe-paths",
    "allow-empty",
    "binary",
    "allow-binary-replacement",
]);
const SHOWS_INSTEAD_OF_APPLYING: [&str; 4] = ["check", "stat", "numstat", "summary"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FilesWritten {
    pub named: Vec<PathBuf>,
    pub only_removed: Vec<PathBuf>,
    pub something_not_named: bool,
}

pub fn files_written(command: &str, folder: &Path) -> FilesWritten {
    files_written_around(command, folder, |_| false).before
}

impl RanIn {
    pub fn files_written_by_program(&self, folder: &Path) -> FilesWritten {
        let mut writes = Writes::from(folder);
        let at = At::new(self.folder.as_deref(), &self.filled_in_later, false);
        writes.by_program(self, &at, self.given_on_its_input.clone());
        writes.files
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct WrittenAround {
    pub before: FilesWritten,
    pub by_what_it_printed: FilesWritten,
    pub unnamed_in_an_earlier_pipeline: bool,
    pub after: FilesWritten,
}

pub fn files_written_around(
    command: &str,
    folder: &Path,
    is_the_one: impl Fn(&Ran) -> bool,
) -> WrittenAround {
    written_in_order(command, folder, Sight::of_the_call_alone(), is_the_one)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Now {
    Before,
    InItsPipeline,
    After,
}

impl Now {
    fn then(self, is_the_one: bool, is_fed_by_a_pipe: bool) -> Now {
        match self {
            _ if is_the_one => Now::InItsPipeline,
            Now::InItsPipeline if is_fed_by_a_pipe => Now::InItsPipeline,
            Now::InItsPipeline | Now::After => Now::After,
            Now::Before => Now::Before,
        }
    }
}

impl FilesWritten {
    fn add(&mut self, more: FilesWritten) {
        let is_written =
            |path: &PathBuf| more.named.contains(path) && !more.only_removed.contains(path);
        self.only_removed.retain(|gone| !is_written(gone));
        for gone in more.only_removed {
            if !self.named.contains(&gone) {
                self.only_removed.push(gone);
            }
        }
        for path in more.named {
            if !self.named.contains(&path) {
                self.named.push(path);
            }
        }
        self.something_not_named |= more.something_not_named;
    }
}

impl WrittenAround {
    fn add(&mut self, now: Now, files: FilesWritten) {
        match now {
            Now::Before => self.before.add(files),
            Now::InItsPipeline => self.by_what_it_printed.add(files),
            Now::After => self.after.add(files),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RanAndWrote {
    pub ran: Option<RanIn>,
    pub shows: Vec<PathBuf>,
    pub wrote: FilesWritten,
}

pub fn everything_ran_with_the_files_it_wrote(command: &str, folder: &Path) -> Vec<RanAndWrote> {
    let mut walked = walk_with(
        command,
        Scope::that_tells_its_folder(),
        folder,
        Sight {
            is_there: is_named_in_full,
            substitutions_before_pipeline: true,
            ..Sight::of_the_call_alone()
        },
    );
    let mut all = Vec::new();
    each_with_what_it_wrote(&mut walked, Writes::from(folder), |found, wrote| {
        let found = found.map(|(_, found)| found);
        all.push(RanAndWrote {
            ran: found.map(|found| found.ran_in.clone()),
            shows: found.map_or_else(Vec::new, |found| Writes::from(folder).shown_by(found)),
            wrote,
        });
    });
    all
}

pub(crate) fn written_in_order(
    command: &str,
    folder: &Path,
    sight: Sight<'_>,
    is_the_one: impl Fn(&Ran) -> bool,
) -> WrittenAround {
    let mut around = WrittenAround::default();
    let mut now = Now::Before;
    let mut walked = walk_telling_its_folder(command, folder, sight);
    let matched: Vec<_> = walked
        .found
        .iter()
        .map(|found| is_the_one(&found.ran_in.ran))
        .collect();
    for opened in &mut walked.opened {
        if let Some(end) = opened.subshell_ends_before
            && let Some(nth) = (opened.before_the_command..end).find(|&nth| matched[nth])
        {
            opened.before_the_command = nth;
        }
    }
    each_with_what_it_wrote(&mut walked, Writes::from(folder), |found, wrote| {
        let matches = found.is_some_and(|(nth, _)| matched[nth]);
        let piped = found.is_some_and(|(_, found)| matches!(found.input, Input::FromAPipe));
        if matches && !(now == Now::InItsPipeline && piped) {
            around.unnamed_in_an_earlier_pipeline = around.by_what_it_printed.something_not_named;
            let after = std::mem::take(&mut around.after);
            around.before.add(after);
        }
        now = now.then(matches, piped);
        around.add(now, wrote);
    });
    around
}

pub(super) fn in_the_body(walked: &mut Walked) -> FilesWritten {
    let mut written = FilesWritten::default();
    let here = Writes {
        names_patterns: true,
        ..Writes::from(Path::new("/"))
    };
    each_with_what_it_wrote(walked, here, |_, wrote| written.add(wrote));
    written
}

fn each_with_what_it_wrote(
    walked: &mut Walked,
    mut here: Writes<'_>,
    mut take: impl FnMut(Option<(usize, &Found)>, FilesWritten),
) {
    let Walked { found, opened, .. } = walked;
    opened.sort_by_key(|opened| opened.before_the_command);
    let mut opened = opened.iter().peekable();
    let mut in_a_container = Writes::from(here.base);
    let open = |opened: &Opened, here: &mut Writes<'_>, in_a_container: &mut Writes<'_>| {
        match opened.place {
            Place::ThisMachine => here.opened(opened),
            Place::Container(_) => in_a_container.opened(opened),
            Place::OtherMachine(_) => {}
        }
    };
    let mut passed_on = None;
    for (nth, found) in found.iter().enumerate() {
        while let Some(opened) =
            opened.next_if(|opened| opened.by_no_command && opened.before_the_command <= nth)
        {
            open(opened, &mut here, &mut in_a_container);
            take(None, written_so_far(&mut here, &mut in_a_container));
        }
        while let Some(opened) = opened.next_if(|opened| opened.before_the_command <= nth) {
            open(opened, &mut here, &mut in_a_container);
        }
        let input = match &found.input {
            Input::Text(text) => Some(text.clone()),
            Input::FromAPipe => passed_on.take(),
            _ => None,
        };
        passed_on = input
            .clone()
            .filter(|_| only_passes_its_input_on(&found.ran_in.ran));
        match found.ran_in.place {
            Place::ThisMachine => here.ran(found, input),
            Place::Container(_) => in_a_container.ran(found, input),
            Place::OtherMachine(_) => {}
        }
        take(
            Some((nth, found)),
            written_so_far(&mut here, &mut in_a_container),
        );
    }
    for opened in opened {
        open(opened, &mut here, &mut in_a_container);
        take(None, written_so_far(&mut here, &mut in_a_container));
    }
}

fn written_so_far(here: &mut Writes<'_>, in_a_container: &mut Writes<'_>) -> FilesWritten {
    let mut files = std::mem::take(&mut here.files);
    let there = std::mem::take(&mut in_a_container.files);
    files.something_not_named |= there.something_not_named || !there.named.is_empty();
    files
}

struct Writes<'a> {
    names_patterns: bool,
    base: &'a Path,
    files: FilesWritten,
    folders_made: BTreeSet<PathBuf>,
    texts: BTreeMap<PathBuf, Text>,
}

struct Text {
    text: String,
    is_all_there_is: bool,
}

#[derive(Clone)]
struct At {
    folder: Option<PathBuf>,
    folder_is_in_doubt: bool,
    is_sure: bool,
}

impl At {
    fn new(folder: Option<&Path>, filled_in_later: &[String], is_in_doubt: bool) -> At {
        let is_known = |folder: &&Path| {
            let folder = folder.to_string_lossy();
            !with_what_is_filled_in(&folder, filled_in_later).contains(FILLED_IN_LATER)
        };
        At {
            folder: folder.filter(is_known).map(Path::to_path_buf),
            folder_is_in_doubt: is_in_doubt,
            is_sure: true,
        }
    }

    fn of(found: &Found) -> At {
        At {
            is_sure: found.is_sure,
            ..At::new(
                found.ran_in.folder.as_deref(),
                &found.ran_in.filled_in_later,
                found.folder_is_in_doubt,
            )
        }
    }

    fn unknown() -> At {
        At::new(None, &[], false)
    }
}

fn with_what_is_filled_in(text: &str, later: &[String]) -> String {
    later
        .iter()
        .filter(|later| !later.is_empty())
        .fold(text.to_owned(), |text, later| {
            text.replace(later, FILLED_IN_LATER)
        })
}

fn may_have_the_letter(args: &[String], letter: char, takes_the_rest: &str) -> bool {
    args.iter()
        .filter_map(|arg| arg.strip_prefix('-'))
        .filter(|letters| !letters.starts_with('-'))
        .any(|letters| {
            letters
                .split(|c| takes_the_rest.contains(c))
                .next()
                .is_some_and(|letters| letters.contains(letter))
        })
}

enum Named {
    File { path: PathBuf, is_sure: bool },
    NoFile,
    Unknown,
}

impl<'a> Writes<'a> {
    fn from(base: &'a Path) -> Writes<'a> {
        Writes {
            names_patterns: false,
            base,
            files: FilesWritten::default(),
            folders_made: BTreeSet::new(),
            texts: BTreeMap::new(),
        }
    }

    fn opened(&mut self, opened: &Opened) {
        let at = At {
            is_sure: opened.is_sure,
            ..At::new(
                opened.folder.as_deref(),
                &opened.filled_in_later,
                opened.folder_is_in_doubt,
            )
        };
        for target in &opened.targets {
            let word = with_what_is_filled_in(&target.word, &opened.filled_in_later);
            let named = self.name(&word, &at);
            let holds = match &named {
                Named::File { path, .. } => {
                    let before = self.texts.remove(path);
                    let may_keep_it = target.keeps_what_was_there || opened.is_only_sometimes;
                    let text = opened.text.as_ref().map(|text| match before {
                        Some(before) if may_keep_it => Text {
                            text: format!("{}\n{text}", before.text),
                            ..before
                        },
                        _ => Text {
                            text: text.clone(),
                            is_all_there_is: !target.keeps_what_was_there,
                        },
                    });
                    text.map(|text| (path.clone(), text))
                }
                _ => None,
            };
            self.put(named, &at);
            self.texts.extend(holds);
        }
    }

    fn ran(&mut self, found: &Found, input: Option<String>) {
        self.by_program(&found.ran_in, &At::of(found), input);
    }

    fn by_program(&mut self, found: &RanIn, at: &At, input: Option<String>) {
        let Ran {
            program,
            args_as_sh_splits_them: args,
            code,
            read_from,
            ..
        } = &found.ran;
        if args.iter().all(|arg| ONLY_TELLS.contains(&arg.as_str())) && !args.is_empty() {
            return;
        }
        let filled_in = |text: &String| with_what_is_filled_in(text, &found.filled_in_later);
        let args: Vec<String> = args.iter().map(filled_in).collect();
        let home = match found.variables.get(scope::HOME) {
            Some(home) => Some(filled_in(home)),
            None => std::env::home_dir().map(|home| home.to_string_lossy().into_owned()),
        };
        let home = home.as_deref();
        let input = |writes: &mut Writes<'_>| {
            input.or_else(|| writes.text_of(&filled_in(read_from.last()?), at))
        };
        match program.as_str() {
            "tee" => self.each_operand(TEE, &args, at),
            "rm" => self.each_removed(RM, &args, at),
            "unlink" => self.each_removed(UNLINK, &args, at),
            "truncate" => self.each_operand(TRUNCATE, &args, at),
            "touch" => self.each_operand(TOUCH, &args, at),
            "mkdir" => {
                for arg in &args {
                    self.makes_the_folder(arg, at);
                }
            }
            "cp" => self.copies(COPIES, &args, Sources::Stay, at),
            "mv" => self.copies(COPIES, &args, Sources::Go, at),
            "install" => self.copies(INSTALL, &args, Sources::Stay, at),
            "sed" => self.sed(&args, at),
            "patch" => {
                let input = input(self);
                self.patch(&args, input, at);
            }
            GIT => {
                let input = input(self);
                self.git(&args, input, at);
            }
            program if APPLIES_AN_ENVELOPE.contains(&program) => {
                let input = input(self);
                self.envelope(args.first().or(input.as_ref()), at);
            }
            "perl" if self.perl(&args, at) => {}
            _ => {
                if let Some(code) = code {
                    self.script(&filled_in(&code.code), &code.interpreter, home, at);
                    return;
                }
                let words: Vec<&str> = args.iter().map(String::as_str).collect();
                let Some(interpreter) = interpreter_of_its_input(program, &words) else {
                    return;
                };
                let has_only_short_options = words.iter().all(|word| word.len() <= 2);
                if let Some(code) = input(self) {
                    self.script(&code, interpreter, home, at);
                } else if found.is_fed_by_a_pipe && has_only_short_options {
                    self.cannot_name();
                }
            }
        }
    }

    fn shown_by(&self, found: &Found) -> Vec<PathBuf> {
        if found.ran_in.place != Place::ThisMachine {
            return Vec::new();
        }
        let at = At::of(found);
        let words = found.ran_in.ran.reads().into_iter();
        words
            .filter(|word| !word.contains('['))
            .map(|word| with_what_is_filled_in(&word, &found.ran_in.filled_in_later))
            .filter_map(|word| match self.name(&word, &at) {
                Named::File { path, .. } => Some(path),
                Named::NoFile | Named::Unknown => None,
            })
            .collect()
    }

    fn cannot_name(&mut self) {
        self.files.something_not_named = true;
    }

    fn put(&mut self, named: Named, at: &At) {
        self.leaves(named, After::Written, at);
    }

    fn leaves(&mut self, named: Named, after: After, at: &At) {
        match named {
            Named::NoFile => return,
            Named::Unknown => self.cannot_name(),
            Named::File { path, is_sure } => {
                self.files.something_not_named |= !is_sure;
                self.texts.remove(&path);
                match after {
                    After::Written => self.files.only_removed.retain(|gone| *gone != path),
                    After::Gone if !self.files.named.contains(&path) => {
                        self.files.only_removed.push(path.clone());
                    }
                    After::Gone => {}
                }
                if !self.files.named.contains(&path) {
                    self.files.named.push(path);
                }
            }
        }
        self.files.something_not_named |= !at.is_sure;
    }

    fn write(&mut self, word: &str, at: &At) {
        self.changes(word, After::Written, at);
    }

    fn remove(&mut self, word: &str, at: &At) {
        self.changes(word, After::Gone, at);
    }

    fn changes(&mut self, word: &str, after: After, at: &At) {
        let named = self.name(word, at);
        self.leaves(named, after, at);
        self.files.something_not_named |= word.contains('[');
    }

    fn name(&self, word: &str, at: &At) -> Named {
        if word.is_empty() {
            return Named::NoFile;
        }
        let below = |starts: &[&str]| {
            starts
                .iter()
                .filter_map(|start| word.strip_prefix(start))
                .find(|rest| rest.is_empty() || rest.starts_with('/'))
                .map(|rest| rest.trim_start_matches('/'))
        };
        let (from, rest) = if let Some(rest) = below(&HOME) {
            let home = At {
                folder: std::env::home_dir(),
                ..At::unknown()
            };
            (home, rest)
        } else {
            (at.clone(), word)
        };
        let is_known_only_when_it_runs = the_shell_changes(rest)
            || (!self.names_patterns && rest.contains(['*', '?']))
            || rest.contains(FILLED_IN_LATER)
            || rest.starts_with('~');
        if is_known_only_when_it_runs {
            return Named::Unknown;
        }
        self.literally(rest, &from)
    }

    fn whole_path_of(&self, path: &Path) -> PathBuf {
        normal(&match path.strip_prefix(WHERE_THE_CALL_STARTS) {
            Ok(below) => self.base.join(below),
            Err(_) => path.to_path_buf(),
        })
    }

    fn literally(&self, path: &str, at: &At) -> Named {
        if path.starts_with(DEVICES) && !path.starts_with(MEMORY_THAT_HOLDS_FILES) {
            return Named::NoFile;
        }
        let path = Path::new(path);
        match &at.folder {
            _ if path.is_absolute() => Named::File {
                path: self.whole_path_of(path),
                is_sure: true,
            },
            Some(folder) => Named::File {
                path: self.whole_path_of(&folder.join(path)),
                is_sure: !at.folder_is_in_doubt,
            },
            None => Named::Unknown,
        }
    }

    fn text_of(&mut self, word: &str, at: &At) -> Option<String> {
        let Named::File { path, .. } = self.name(word, at) else {
            return None;
        };
        let Text {
            text,
            is_all_there_is,
        } = self.texts.get(&path)?;
        self.files.something_not_named |= !is_all_there_is;
        Some(text.clone())
    }

    fn makes_the_folder(&mut self, word: &str, at: &At) {
        if let Named::File { path, .. } = self.name(word, at) {
            let made = path.ancestors().map(Path::to_path_buf);
            self.folders_made.extend(made);
        }
    }

    fn holds_files(&self, named: &Named) -> bool {
        matches!(
            named,
            Named::File { path, .. } if path.is_dir() || self.folders_made.contains(path)
        )
    }

    fn read(&mut self, options: Options, args: &[String]) -> Option<Words> {
        let words = options.read_as_written(args);
        if words.is_none() {
            self.cannot_name();
        }
        words
    }

    fn each_operand(&mut self, options: Options, args: &[String], at: &At) {
        if let Some(words) = self.read(options, args) {
            for operand in words.operands() {
                self.write(operand, at);
            }
        }
    }

    fn each_removed(&mut self, options: Options, args: &[String], at: &At) {
        if let Some(words) = self.read(options, args) {
            for operand in words.operands() {
                self.remove(operand, at);
            }
        }
    }

    fn copies(&mut self, options: Options, args: &[String], sources: Sources, at: &At) {
        let Some(words) = self.read(options, args) else {
            return;
        };
        if words.has("directory") {
            for folder in words.operands() {
                self.makes_the_folder(folder, at);
            }
            return;
        }
        let operands = words.operands();
        let (from, into, is_a_folder) = match words.value("target-directory") {
            Some(folder) => (operands, folder, true),
            None => match operands.split_last() {
                Some((into, from)) if !from.is_empty() => (
                    from,
                    into.as_str(),
                    !words.has("no-target-directory")
                        && (from.len() > 1 || self.is_a_folder(into, at)),
                ),
                Some((only, _)) if matches!(self.name(only, at), Named::Unknown) => {
                    return self.cannot_name();
                }
                _ => return,
            },
        };
        if words.has_any(&["backup", "b"]) {
            self.cannot_name();
        }
        for source in from {
            if sources == Sources::Go {
                self.remove(source, at);
            }
            let is_all_inside_a_folder = matches!(source.rsplit('/').next(), Some("." | ".."));
            if !is_a_folder && !is_all_inside_a_folder {
                self.write(into, at);
            } else if words.has("parents") {
                self.write(&format!("{into}/{}", source.trim_start_matches('/')), at);
            } else {
                self.write_into(source, into, at);
            }
        }
    }

    fn write_into(&mut self, source: &str, folder: &str, at: &At) {
        match source.trim_end_matches('/').rsplit('/').next() {
            Some("" | "." | "..") | None => {
                self.write(folder, at);
                self.cannot_name();
            }
            Some(name) => self.write(&format!("{}/{name}", folder.trim_end_matches('/')), at),
        }
    }

    fn is_a_folder(&self, word: &str, at: &At) -> bool {
        let is_written_as_one =
            word.ends_with('/') || matches!(word.rsplit('/').next(), Some("." | ".." | "~"));
        is_written_as_one || self.holds_files(&self.name(word, at))
    }

    fn edited_in_place(&mut self, files: &[String], kept_as: Option<&str>, at: &At) {
        for file in files {
            self.write(file, at);
            match kept_as {
                None => {}
                Some(ending) if ending.contains(['*', '/']) => self.cannot_name(),
                Some(ending) => self.write(&format!("{file}{ending}"), at),
            }
        }
    }

    fn sed(&mut self, args: &[String], at: &At) {
        let Some(words) = SED.read_as_written(args) else {
            let may_be_long = args
                .iter()
                .filter_map(|arg| arg.strip_prefix("--")?.split('=').next())
                .any(|name| !name.is_empty() && IN_PLACE.starts_with(name));
            if may_be_long || may_have_the_letter(args, 'i', "efl") {
                self.cannot_name();
            }
            return;
        };
        if !words.has("in-place") {
            return;
        }
        let mut files = words.operands();
        if let [ending, after @ ..] = files
            && ending.is_empty()
        {
            files = after;
        }
        if !words.has_any(&["expression", "file"]) {
            files = files.get(1..).unwrap_or_default();
        }
        self.edited_in_place(files, words.value("in-place"), at);
    }

    fn perl(&mut self, args: &[String], at: &At) -> bool {
        let Some(words) = PERL.read_as_written(args) else {
            if may_have_the_letter(args, 'i', "eEIMmFdDxCV") {
                self.cannot_name();
            }
            return false;
        };
        if !words.has("i") {
            return false;
        }
        let mut files = words.operands();
        if !words.has_any(&["e", "E"]) {
            files = files.get(1..).unwrap_or_default();
        }
        self.edited_in_place(files, words.value("i"), at);
        true
    }

    fn envelope(&mut self, patch: Option<&String>, at: &At) {
        let codex::Named {
            edited: files,
            removed,
        } = patch.map_or_else(codex::Named::default, |patch| codex::named_in(patch));
        if files.is_empty() {
            self.cannot_name();
        }
        for file in files {
            let named = self.literally(&file.to_string_lossy(), at);
            self.leaves(named, After::gone_if(removed.contains(&file)), at);
        }
    }

    fn patch(&mut self, args: &[String], input: Option<String>, at: &At) {
        let Some(words) = self.read(PATCH, args) else {
            return;
        };
        if words.has_any(&["dry-run", "check"]) {
            return;
        }
        let operands = words.operands();
        let given_as = words
            .value("input")
            .or(operands.get(1).map(String::as_str))
            .filter(|given| !STANDARD_INPUT.contains(given));
        let text = match given_as {
            Some(file) => self.text_of(file, at),
            None => input,
        };
        let at = &match words.value("directory") {
            Some(folder) => self.below(at, folder),
            None => at.clone(),
        };
        if words.has_any(&["backup", "reject-file", "prefix", "suffix"]) {
            self.cannot_name();
        }
        if let Some(only) = words
            .value("output")
            .or(operands.first().map(String::as_str))
        {
            if !STANDARD_INPUT.contains(&only) {
                self.write(only, at);
            }
            return;
        }
        let strip = match words.value("strip").map(str::parse) {
            None => Strip::AllFolders,
            Some(Ok(count)) => Strip::Leading(count),
            Some(Err(_)) => return self.cannot_name(),
        };
        let applied = Applied::reversed_if(words.has("reverse"));
        self.changed_by_a_diff(text.as_deref(), strip, applied, at, at);
    }

    fn changed_by_a_diff(
        &mut self,
        text: Option<&str>,
        strip: Strip,
        applied: Applied,
        at: &At,
        at_for_git: &At,
    ) {
        let read = diff::read(text.unwrap_or_default(), strip, applied);
        if read.files.is_empty() || read.something_not_named {
            self.cannot_name();
        }
        for file in read.files {
            let at = if file.is_from_git { at_for_git } else { at };
            let named = self.literally(&file.path, at);
            self.leaves(named, After::gone_if(file.is_removed), at);
        }
    }

    fn below(&self, at: &At, word: &str) -> At {
        let (folder, folder_is_in_doubt) = match self.name(word, at) {
            Named::File { path, is_sure } => (Some(path), !is_sure),
            _ => (None, false),
        };
        At {
            folder,
            folder_is_in_doubt,
            is_sure: at.is_sure,
        }
    }

    fn git(&mut self, args: &[String], input: Option<String>, at: &At) {
        let words = GitWords::of(args);
        if !matches!(words.name, "mv" | "rm" | "apply") {
            return;
        }
        let mut at = at.clone();
        let mut before = words.before.iter();
        while let Some(word) = before.next() {
            if word == "-C" {
                at = before
                    .next()
                    .map_or_else(At::unknown, |below| self.below(&at, below));
            }
        }
        let at = &at;
        match words.name {
            "mv" => {
                let shows_only = GIT_MV
                    .read_as_written(words.args)
                    .is_some_and(|words| words.has("dry-run"));
                if !shows_only {
                    self.copies(GIT_MV, words.args, Sources::Go, at);
                }
            }
            "rm" => self.git_rm(words.args, at),
            _ => self.git_apply(words.args, input, at),
        }
    }

    fn git_rm(&mut self, args: &[String], at: &At) {
        let Some(words) = self.read(GIT_RM, args) else {
            return;
        };
        if words.has_any(&["dry-run", "cached"]) {
            return;
        }
        if words.has("pathspec-from-file") {
            self.cannot_name();
        }
        for operand in words.operands() {
            if operand.starts_with(':') {
                self.cannot_name();
            } else {
                self.remove(operand, at);
            }
        }
    }

    fn git_apply(&mut self, args: &[String], input: Option<String>, at: &At) {
        let Some(words) = self.read(GIT_APPLY, args) else {
            return;
        };
        let shows_only = words.has_any(&SHOWS_INSTEAD_OF_APPLYING) && !words.has("apply");
        if shows_only || words.has("cached") {
            return;
        }
        if words.has("reject") {
            self.cannot_name();
        }
        let strip = match words.value("p").map(str::parse) {
            None => Strip::Leading(1),
            Some(Ok(count)) => Strip::Leading(count),
            Some(Err(_)) => return self.cannot_name(),
        };
        let mut top = At {
            folder: at
                .folder
                .as_deref()
                .map(|folder| self.top_of_the_checkout(folder)),
            ..at.clone()
        };
        let mut folder = at.clone();
        if let Some(below) = words.value("directory") {
            top = self.below(&top, below);
            folder.clone_from(&top);
        }
        let texts: Vec<Option<String>> = if words.operands().is_empty() {
            vec![input]
        } else {
            words
                .operands()
                .iter()
                .map(|patch| {
                    if STANDARD_INPUT.contains(&patch.as_str()) {
                        input.clone()
                    } else {
                        self.text_of(patch, at)
                    }
                })
                .collect()
        };
        let applied = Applied::reversed_if(words.has("reverse"));
        for text in texts {
            self.changed_by_a_diff(text.as_deref(), strip, applied, &folder, &top);
        }
    }

    fn top_of_the_checkout(&self, folder: &Path) -> PathBuf {
        let folder = self.whole_path_of(folder);
        folder
            .ancestors()
            .find(|above| os::has_checkout(above))
            .unwrap_or(&folder)
            .to_path_buf()
    }

    fn script(&mut self, code: &str, interpreter: &str, home: Option<&str>, at: &At) {
        let written = script::written_by(code, interpreter, home);
        if written.something_not_named {
            self.cannot_name();
        }
        let mut at = at.clone();
        at.folder.take_if(|_| written.moves_to_another_folder);
        let at = &at;
        for target in written.targets {
            match target {
                Target::File(path) => self.write_from_a_script(&path, After::Written, at),
                Target::Removed(path) => self.write_from_a_script(&path, After::Gone, at),
                Target::Copy { from, to } => {
                    let is_a_folder =
                        to.ends_with('/') || self.holds_files(&self.literally(&to, at));
                    match from {
                        _ if !is_a_folder => self.write_from_a_script(&to, After::Written, at),
                        Some(from) => match Path::new(&from).file_name() {
                            Some(name) => {
                                let file = Path::new(&to).join(name);
                                self.write_from_a_script(
                                    &file.to_string_lossy(),
                                    After::Written,
                                    at,
                                );
                            }
                            None => self.cannot_name(),
                        },
                        None => self.cannot_name(),
                    }
                }
            }
        }
    }

    fn write_from_a_script(&mut self, path: &str, after: After, at: &At) {
        let the_shell_may_have_changed_it = the_shell_changes(&path.replace('{', ""));
        let named = if path.is_empty() {
            Named::NoFile
        } else if the_shell_may_have_changed_it || path.contains(FILLED_IN_LATER) {
            Named::Unknown
        } else {
            self.literally(path, at)
        };
        self.leaves(named, after, at);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    Written,
    Gone,
}

impl After {
    fn gone_if(is_removed: bool) -> After {
        if is_removed {
            After::Gone
        } else {
            After::Written
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sources {
    Stay,
    Go,
}

#[cfg(test)]
mod tests;
