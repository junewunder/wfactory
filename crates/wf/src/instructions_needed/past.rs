use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use serde_json::Value;

use super::named::inside;
use super::package_scripts::with_the_script_run_in_full;
use crate::report::shell::git::{GitWords, with_home};
use crate::report::shell::{self, RanIn};
use crate::report::{BASH_TOOL, EDIT_TOOLS, GREP_TOOL, KeptFile, READ_TOOL};

const SKILL_TOOL: &str = "Skill";
const MOST_READERS: usize = 4;
const ONLY_NAMES_FILES: [&str; 20] = [
    "[", "[[", "basename", "cd", "dirname", "du", "echo", "exa", "eza", "fd", "fdfind", "file",
    "find", "ls", "printf", "readlink", "realpath", "stat", "test", "tree",
];
const SEARCHES_THAT_ONLY_LIST_FILES: [(&str, &str); 2] = [("rg", "--files"), ("ag", "-g")];
const AG_FLAGS: shell::Flags = shell::flags(
    "Ggm",
    &[
        "depth",
        "file-search-regex",
        "ignore",
        "ignore-dir",
        "max-count",
        "path-to-ignore",
        "workers",
    ],
)
.with_optional_numbers("ABC");
const NAMES_BRANCHES_TOO: [&str; 2] = ["gh", "glab"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Touched {
    Inside(String),
    Outside(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ran {
    pub program: String,
    pub args: Vec<String>,
}

impl Ran {
    pub fn of(program: String, args: Vec<String>) -> Ran {
        Ran {
            args: with_the_script_run_in_full(&program, args),
            program,
        }
    }
}

#[derive(Debug, Default)]
pub struct Session {
    pub touched: BTreeSet<Touched>,
    pub ran: BTreeSet<Ran>,
    pub skills: BTreeSet<String>,
}

pub struct Places {
    pub checkouts: Vec<PathBuf>,
    pub home: Option<PathBuf>,
}

pub fn sessions(files: &[KeptFile], places: &Places) -> Vec<Session> {
    let mut by_session: BTreeMap<PathBuf, Vec<&KeptFile>> = BTreeMap::new();
    for file in files {
        by_session.entry(file.session()).or_default().push(file);
    }
    let of_each: Vec<Vec<&KeptFile>> = by_session.into_values().collect();
    let next = AtomicUsize::new(0);
    let read_some = || {
        let mut some = Vec::new();
        while let Some(files) = of_each.get(next.fetch_add(1, Ordering::Relaxed)) {
            some.push(places.what_was_done_in(files));
        }
        some
    };
    let readers = thread::available_parallelism().map_or(1, usize::from);
    thread::scope(|scope| {
        let others: Vec<_> = (1..readers.min(MOST_READERS))
            .map(|_| scope.spawn(read_some))
            .collect();
        let mut sessions = read_some();
        for other in others {
            match other.join() {
                Ok(some) => sessions.extend(some),
                Err(panicked) => std::panic::resume_unwind(panicked),
            }
        }
        sessions
    })
}

fn only_names_files(program: &str, args: &[String]) -> bool {
    ONLY_NAMES_FILES.contains(&program)
        || SEARCHES_THAT_ONLY_LIST_FILES
            .iter()
            .any(|(search, flag)| *search == program && args.iter().any(|arg| arg == flag))
}

fn resolve(folder: &Path, path: &str, home: Option<&Path>) -> PathBuf {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => folder.join(path),
    }
}

fn glob_under_a_searched_path(
    glob: &str,
    files: &[&str],
    folder: &Path,
    home: Option<&Path>,
) -> bool {
    if !glob.contains('/') || glob.starts_with('!') {
        return false;
    }
    let normal = |path: &str| shell::normal(&resolve(folder, path, home));
    let path = normal(glob);
    files
        .iter()
        .any(|file| *file != "-" && path.starts_with(normal(file)))
}

fn searched_paths(
    ran: &shell::Ran,
    folder: Option<&Path>,
    home: Option<&Path>,
    has_input: bool,
) -> Option<Vec<String>> {
    let options = match ran.program.as_str() {
        "rg" => shell::RIPGREP_FLAGS,
        "ag" => AG_FLAGS,
        "grep" | "egrep" | "fgrep" => shell::GREP_FLAGS,
        _ => return None,
    };
    let args = &ran.args_as_sh_splits_them;
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (flags, operands) = options.read_among_operands(&words);
    let mut paths = ran.read_from.clone();
    let ripgrep = ran.program == "rg";
    let ag = ran.program == "ag";
    if flags.has(&["help", "version", "V"])
        || (ripgrep && flags.has(&["h", "files", "type-list", "generate"]))
        || (ag && flags.has(&["g", "h", "list-file-types"]))
    {
        return Some(paths);
    }
    let mut files = if flags.value(shell::GIVE_THE_PATTERN).is_some() {
        operands.as_slice()
    } else if let Some((_, files)) = operands.split_first() {
        files
    } else {
        return Some(paths);
    };
    let searches_here = if ripgrep || ag {
        (!has_input && ran.read_from.is_empty())
            || (ripgrep && flags.values(&["f", "file"]).any(|file| file == "-"))
    } else {
        flags.has(shell::GREP_GOES_INTO_FOLDERS)
    };
    if files.is_empty() && searches_here {
        files = &["."];
    }
    if ripgrep {
        let folder = folder.unwrap_or(Path::new("/"));
        let globs = flags.values(&["g", "glob", "iglob"]);
        paths.extend(
            globs
                .filter(|glob| glob_under_a_searched_path(glob, files, folder, home))
                .map(str::to_owned),
        );
    }
    let inputs = flags.values(&["f", "file", "ignore-file", "exclude-from", "pre"]);
    paths.extend(
        files
            .iter()
            .copied()
            .chain(inputs)
            .filter(|path| *path != "-")
            .map(str::to_owned),
    );
    Some(paths)
}

struct Seen<'a> {
    places: &'a Places,
    checkouts: Vec<&'a Path>,
    session: Session,
}

impl Places {
    fn what_was_done_in(&self, files: &[&KeptFile]) -> Session {
        let started_in = files
            .iter()
            .flat_map(|file| &file.kept.calls)
            .find_map(|call| call.cwd.as_deref());
        let mut checkouts: Vec<&Path> = self.checkouts.iter().map(PathBuf::as_path).collect();
        checkouts.extend(started_in.filter(|started_in| {
            let is_known = checkouts.iter().any(|top| started_in.starts_with(top));
            !is_known || !started_in.exists()
        }));
        checkouts.sort_by_key(|top| std::cmp::Reverse(top.components().count()));
        let mut seen = Seen {
            places: self,
            checkouts,
            session: Session::default(),
        };
        for kept in files.iter().flat_map(|file| &file.kept.calls) {
            if kept.call.refusals.is_empty() {
                let cwd = kept.cwd.as_deref().unwrap_or(Path::new("/"));
                seen.call(&kept.call.name, &kept.call.input, cwd);
            }
        }
        seen.session
    }
}

impl Seen<'_> {
    fn call(&mut self, tool: &str, input: &str, cwd: &Path) {
        if tool == BASH_TOOL {
            return self.command(input, cwd);
        }
        let input: Value = serde_json::from_str(input).unwrap_or_default();
        let given = |field: &str| input[field].as_str();
        if tool == READ_TOOL || EDIT_TOOLS.contains(&tool) {
            if let Some(path) = given("file_path").or_else(|| given("notebook_path")) {
                self.touch(cwd, path);
            }
        } else if tool == GREP_TOOL {
            let searched = given("path").unwrap_or(".");
            match given("glob").filter(|glob| glob.contains('/')) {
                Some(glob) => self.touch(cwd, &format!("{searched}/{glob}")),
                None => self.touch(cwd, searched),
            }
        } else if tool == SKILL_TOOL
            && let Some(skill) = given("skill")
        {
            let skill = skill.trim_start_matches('/').to_owned();
            self.session.skills.insert(skill);
        }
    }

    fn command(&mut self, command: &str, cwd: &Path) {
        let pipelines = shell::pipelines(command);
        let programs_typed: Vec<&str> = pipelines
            .iter()
            .flat_map(|pipeline| &pipeline.commands)
            .filter_map(|simple| {
                let typed = simple.program_and_arguments_after_keywords_and_assignments();
                typed.first().copied().filter(|word| word.contains('/'))
            })
            .collect();
        for found in shell::everything_ran_in_the_past_with_folders_as_named(command, cwd) {
            self.command_ran(found, &programs_typed);
        }
        let written = shell::files_written(command, cwd);
        for path in written.named.iter().chain(&written.only_removed) {
            self.touch(cwd, &path.to_string_lossy());
        }
    }

    fn command_ran(&mut self, found: RanIn, programs_typed: &[&str]) {
        let has_input = found.is_fed_by_a_pipe || found.given_on_its_input.is_some();
        let RanIn {
            ran, mut folder, ..
        } = found;
        let program = ran.program.as_str();
        let only_names_files = only_names_files(program, &ran.args);
        let home = self.places.home.as_deref();
        let mut paths = Vec::new();
        if program == "git" {
            let args = with_home(&ran.args, home);
            let words = GitWords::of(&args);
            folder = words.folder_from(folder.as_deref());
            let is_there = |path: &str| self.in_any_checkout(folder.as_deref(), path, Path::exists);
            let is_folder =
                |path: &str| self.in_any_checkout(folder.as_deref(), path, Path::is_dir);
            let from_top = |path: &str| self.path_from_top(folder.as_deref(), path);
            paths.extend(words.files_opened_or_changed(is_there, is_folder, from_top));
            paths.extend(ran.read_from.iter().cloned());
        } else if let Some(searched) = searched_paths(&ran, folder.as_deref(), home, has_input) {
            paths = searched;
        } else if !only_names_files {
            paths.extend(ran.reads());
            paths.extend(ran.searches_in());
            if paths.is_empty() {
                let named = ran.paths_named.iter().filter(|path| {
                    path.contains(['/', '.'])
                        && (!NAMES_BRANCHES_TOO.contains(&program)
                            || self.in_any_checkout(folder.as_deref(), path, Path::exists))
                });
                paths.extend(named.chain(&ran.read_from).cloned());
            }
        }
        let is_it = |typed: &&&str| shell::program_named(typed) == program;
        paths.extend(
            programs_typed
                .iter()
                .filter(is_it)
                .map(|it| (*it).to_owned()),
        );
        for path in paths {
            if path.contains(char::is_whitespace) {
                continue;
            }
            match &folder {
                Some(folder) => self.touch(folder, &path),
                None if path.starts_with(['/', '~']) => self.touch(Path::new("/"), &path),
                None => {}
            }
        }
        let args: Vec<&str> = ran.args.iter().map(String::as_str).collect();
        if !only_names_files
            && program != "ag"
            && !shell::only_reads(program, &args)
            && let Some(folder) = &folder
        {
            self.touch(folder, ".");
        }
        self.session.ran.insert(Ran::of(ran.program, ran.args));
    }

    fn path_from_top(&self, folder: Option<&Path>, path: &str) -> String {
        if let Some(folder) = folder.map(shell::normal)
            && let Some(top) = self.checkouts.iter().find(|top| folder.starts_with(top))
        {
            return top.join(path).to_string_lossy().into_owned();
        }
        path.to_owned()
    }

    fn in_any_checkout(
        &self,
        folder: Option<&Path>,
        path: &str,
        matches: fn(&Path) -> bool,
    ) -> bool {
        let path = folder.unwrap_or(Path::new("/")).join(path);
        let within = || self.checkouts.iter().find_map(|top| inside(top, &path));
        matches(&path)
            || within().is_some_and(|path| {
                let mut tops = self.places.checkouts.iter();
                tops.any(|top| matches(&top.join(&path)))
            })
    }

    fn touch(&mut self, folder: &Path, path: &str) {
        let path = resolve(folder, path, self.places.home.as_deref());
        let within = self.checkouts.iter().find_map(|top| inside(top, &path));
        self.session.touched.insert(match within {
            Some(path) => Touched::Inside(path),
            None => Touched::Outside(shell::normal(&path)),
        });
    }
}
