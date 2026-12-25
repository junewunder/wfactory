mod diff;
mod script;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::git::{GIT, GitWords};
use super::options::{Options, Words, the_shell_changes};
use super::reading::{Found, Opened, Place, Walked, is_named_plainly, walk};
use super::scope::Input;
use super::through::{FILLED_IN_LATER, only_passes_its_input_on};
use super::{Ran, normal};
use crate::hook::codex;
use diff::Strip;
use script::Target;

const DEVICES: &str = "/dev/";
const MEMORY_THAT_HOLDS_FILES: &str = "/dev/shm/";
const NO_FILE: &str = "/dev/null";
const STANDARD_INPUT: [&str; 2] = ["-", "/dev/stdin"];
const ONLY_TELLS: [&str; 2] = ["--help", "--version"];
const APPLIES_AN_ENVELOPE: [&str; 2] = [codex::PATCH, "applypatch"];
const FOLDER_OF_THE_SHELL: [&str; 2] = ["$PWD", "${PWD}"];
const HOME: [&str; 3] = ["~", "$HOME", "${HOME}"];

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
    pub something_not_named: bool,
}

pub fn files_written(command: &str, folder: &Path) -> FilesWritten {
    let Walked { found, opened, .. } = walk(command, Path::new(""), is_named_plainly);
    let mut here = Writes::from(folder);
    let mut in_a_container = Writes::from(folder);
    for opened in &opened {
        match opened.place {
            Place::ThisMachine => here.opened(opened),
            Place::Container(_) => in_a_container.opened(opened),
            Place::OtherMachine(_) => {}
        }
    }
    let mut passed_on = None;
    for found in &found {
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
    }
    let mut files = here.files;
    files.something_not_named |=
        in_a_container.files.something_not_named || !in_a_container.files.named.is_empty();
    files
}

struct Writes<'a> {
    base: &'a Path,
    files: FilesWritten,
    folders_made: BTreeSet<PathBuf>,
    texts: BTreeMap<PathBuf, String>,
}

#[derive(Clone, Copy)]
struct At<'a> {
    folder: Option<&'a Path>,
    is_sure: bool,
}

enum Named {
    File(PathBuf),
    NoFile,
    Unknown,
}

impl<'a> Writes<'a> {
    fn from(base: &'a Path) -> Writes<'a> {
        Writes {
            base,
            files: FilesWritten::default(),
            folders_made: BTreeSet::new(),
            texts: BTreeMap::new(),
        }
    }

    fn opened(&mut self, opened: &Opened) {
        let at = At {
            folder: opened.folder.as_deref(),
            is_sure: opened.is_sure,
        };
        for target in &opened.targets {
            let named = self.name(target, at);
            if let (Named::File(path), Some(text)) = (&named, &opened.text) {
                self.texts.insert(path.clone(), text.clone());
            }
            self.put(named, at);
        }
    }

    fn ran(&mut self, found: &Found, input: Option<String>) {
        let Ran {
            program,
            args_as_sh_splits_them: args,
            code,
            read_from,
            ..
        } = &found.ran_in.ran;
        let at = At {
            folder: found.ran_in.folder.as_deref(),
            is_sure: found.is_sure,
        };
        if args.iter().all(|arg| ONLY_TELLS.contains(&arg.as_str())) && !args.is_empty() {
            return;
        }
        let args: Vec<String> = match &found.filled_in_later {
            Some(later) if !later.is_empty() => args
                .iter()
                .map(|arg| arg.replace(later, FILLED_IN_LATER))
                .collect(),
            _ => args.clone(),
        };
        let input = || input.or_else(|| self.text_of(read_from.last()?, at));
        match program.as_str() {
            "tee" => self.each_operand(TEE, &args, at),
            "rm" => self.each_operand(RM, &args, at),
            "touch" => self.each_operand(TOUCH, &args, at),
            "mkdir" => {
                for arg in &args {
                    if let Named::File(made) = self.name(arg, at) {
                        self.folders_made.insert(made);
                    }
                }
            }
            "cp" => self.copies(COPIES, &args, Sources::Stay, at),
            "mv" => self.copies(COPIES, &args, Sources::Go, at),
            "install" => self.copies(INSTALL, &args, Sources::Stay, at),
            "sed" => self.sed(&args, at),
            "patch" => {
                let input = input();
                self.patch(&args, input, at);
            }
            GIT => {
                let input = input();
                self.git(&args, input, at);
            }
            program if APPLIES_AN_ENVELOPE.contains(&program) => {
                let input = input();
                self.envelope(args.first().or(input.as_ref()), at);
            }
            "perl" if self.perl(&args, at) => {}
            _ => {
                if let Some(code) = code {
                    self.script(&code.code, &code.interpreter, at);
                }
            }
        }
    }

    fn cannot_name(&mut self) {
        self.files.something_not_named = true;
    }

    fn put(&mut self, named: Named, at: At<'_>) {
        match named {
            Named::NoFile => return,
            Named::Unknown => self.cannot_name(),
            Named::File(path) => {
                if !self.files.named.contains(&path) {
                    self.files.named.push(path);
                }
            }
        }
        self.files.something_not_named |= !at.is_sure;
    }

    fn write(&mut self, word: &str, at: At<'_>) {
        let named = self.name(word, at);
        self.put(named, at);
        self.files.something_not_named |= word.contains('[');
    }

    fn name(&self, word: &str, at: At<'_>) -> Named {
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
            (std::env::home_dir(), rest)
        } else if let Some(rest) = below(&FOLDER_OF_THE_SHELL) {
            (at.folder.map(Path::to_path_buf), rest)
        } else {
            (at.folder.map(Path::to_path_buf), word)
        };
        let is_known_only_when_it_runs = the_shell_changes(rest)
            || rest.contains(['*', '?'])
            || rest.contains(FILLED_IN_LATER)
            || rest.starts_with('~');
        if is_known_only_when_it_runs {
            return Named::Unknown;
        }
        self.literally(rest, from.as_deref())
    }

    fn literally(&self, path: &str, from: Option<&Path>) -> Named {
        if path.starts_with(DEVICES) && !path.starts_with(MEMORY_THAT_HOLDS_FILES) {
            return Named::NoFile;
        }
        let path = Path::new(path);
        match from {
            _ if path.is_absolute() => Named::File(normal(path)),
            Some(from) => Named::File(normal(&self.base.join(from).join(path))),
            None => Named::Unknown,
        }
    }

    fn text_of(&self, word: &str, at: At<'_>) -> Option<String> {
        match self.name(word, at) {
            Named::File(path) => self.texts.get(&path).cloned(),
            _ => None,
        }
    }

    fn read(&mut self, options: Options, args: &[String]) -> Option<Words> {
        let words = options.read_as_written(args);
        if words.is_none() {
            self.cannot_name();
        }
        words
    }

    fn each_operand(&mut self, options: Options, args: &[String], at: At<'_>) {
        if let Some(words) = self.read(options, args) {
            for operand in words.operands() {
                self.write(operand, at);
            }
        }
    }

    fn copies(&mut self, options: Options, args: &[String], sources: Sources, at: At<'_>) {
        let Some(words) = self.read(options, args) else {
            return;
        };
        if words.has("directory") {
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
                self.write(source, at);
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

    fn write_into(&mut self, source: &str, folder: &str, at: At<'_>) {
        match source.trim_end_matches('/').rsplit('/').next() {
            Some("" | "." | "..") | None => {
                self.write(folder, at);
                self.cannot_name();
            }
            Some(name) => self.write(&format!("{}/{name}", folder.trim_end_matches('/')), at),
        }
    }

    fn is_a_folder(&self, word: &str, at: At<'_>) -> bool {
        let is_written_as_one =
            word.ends_with('/') || matches!(word.rsplit('/').next(), Some("." | ".." | "~"));
        is_written_as_one
            || matches!(
                self.name(word, at),
                Named::File(path) if path.is_dir() || self.folders_made.contains(&path)
            )
    }

    fn edited_in_place(&mut self, files: &[String], kept_as: Option<&str>, at: At<'_>) {
        for file in files {
            self.write(file, at);
            match kept_as {
                None => {}
                Some(ending) if ending.contains(['*', '/']) => self.cannot_name(),
                Some(ending) => self.write(&format!("{file}{ending}"), at),
            }
        }
    }

    fn sed(&mut self, args: &[String], at: At<'_>) {
        let Some(words) = SED.read_as_written(args) else {
            if args.iter().any(|arg| arg.starts_with("-i")) {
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

    fn perl(&mut self, args: &[String], at: At<'_>) -> bool {
        let Some(words) = PERL.read_as_written(args).filter(|words| words.has("i")) else {
            return false;
        };
        let mut files = words.operands();
        if !words.has_any(&["e", "E"]) {
            files = files.get(1..).unwrap_or_default();
        }
        self.edited_in_place(files, words.value("i"), at);
        true
    }

    fn envelope(&mut self, patch: Option<&String>, at: At<'_>) {
        let files = patch.map_or_else(Vec::new, |patch| codex::files_in_a_patch(patch));
        if files.is_empty() {
            self.cannot_name();
        }
        for file in files {
            let named = self.literally(&file.to_string_lossy(), at.folder);
            self.put(named, at);
        }
    }

    fn patch(&mut self, args: &[String], input: Option<String>, at: At<'_>) {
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
        let folder = match words.value("directory") {
            Some(folder) => self.folder_below(at.folder, folder),
            None => at.folder.map(Path::to_path_buf),
        };
        let at = At {
            folder: folder.as_deref(),
            ..at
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
        self.changed_by_a_diff(text.as_deref(), strip, at, at);
    }

    fn changed_by_a_diff(
        &mut self,
        text: Option<&str>,
        strip: Strip,
        at: At<'_>,
        at_for_git: At<'_>,
    ) {
        let read = diff::read(text.unwrap_or_default(), strip);
        if read.files.is_empty() || read.something_not_named {
            self.cannot_name();
        }
        for file in read.files {
            let at = if file.is_from_git { at_for_git } else { at };
            let named = self.literally(&file.path, at.folder);
            self.put(named, at);
        }
    }

    fn folder_below(&self, folder: Option<&Path>, word: &str) -> Option<PathBuf> {
        let at = At {
            folder,
            is_sure: true,
        };
        match self.name(word, at) {
            Named::File(path) => Some(path),
            _ => None,
        }
    }

    fn git(&mut self, args: &[String], input: Option<String>, at: At<'_>) {
        let words = GitWords::of(args);
        if !matches!(words.name, "mv" | "rm" | "apply") {
            return;
        }
        let mut folder = at.folder.map(Path::to_path_buf);
        let mut before = words.before.iter();
        while let Some(word) = before.next() {
            if word == "-C" {
                folder = before
                    .next()
                    .and_then(|below| self.folder_below(folder.as_deref(), below));
            }
        }
        let at = At {
            folder: folder.as_deref(),
            ..at
        };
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

    fn git_rm(&mut self, args: &[String], at: At<'_>) {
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
                self.write(operand, at);
            }
        }
    }

    fn git_apply(&mut self, args: &[String], input: Option<String>, at: At<'_>) {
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
        let mut top = at.folder.map(|folder| self.top_of_the_checkout(folder));
        let mut folder = at.folder.map(Path::to_path_buf);
        if let Some(below) = words.value("directory") {
            top = self.folder_below(top.as_deref(), below);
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
        for text in texts {
            self.changed_by_a_diff(
                text.as_deref(),
                strip,
                At {
                    folder: folder.as_deref(),
                    ..at
                },
                At {
                    folder: top.as_deref(),
                    ..at
                },
            );
        }
    }

    fn top_of_the_checkout(&self, folder: &Path) -> PathBuf {
        let folder = normal(&self.base.join(folder));
        folder
            .ancestors()
            .find(|above| above.join(".git").exists())
            .unwrap_or(&folder)
            .to_path_buf()
    }

    fn script(&mut self, code: &str, interpreter: &str, at: At<'_>) {
        let written = script::written_by(code, interpreter);
        if written.something_not_named {
            self.cannot_name();
        }
        let at = At {
            folder: at.folder.filter(|_| !written.moves_to_another_folder),
            ..at
        };
        for target in written.targets {
            match target {
                Target::File(path) => self.write_from_a_script(&path, at),
                Target::Copy { from, to } => {
                    let is_a_folder = to.ends_with('/')
                        || matches!(
                            self.literally(&to, at.folder),
                            Named::File(path) if path.is_dir() || self.folders_made.contains(&path)
                        );
                    match from {
                        _ if !is_a_folder => self.write_from_a_script(&to, at),
                        Some(from) => match Path::new(&from).file_name() {
                            Some(name) => {
                                let file = Path::new(&to).join(name);
                                self.write_from_a_script(&file.to_string_lossy(), at);
                            }
                            None => self.cannot_name(),
                        },
                        None => self.cannot_name(),
                    }
                }
            }
        }
    }

    fn write_from_a_script(&mut self, path: &str, at: At<'_>) {
        let the_shell_may_have_changed_it = the_shell_changes(&path.replace('{', ""));
        let named = if path.is_empty() {
            Named::NoFile
        } else if the_shell_may_have_changed_it {
            Named::Unknown
        } else {
            self.literally(path, at.folder)
        };
        self.put(named, at);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sources {
    Stay,
    Go,
}

#[cfg(test)]
mod tests;
