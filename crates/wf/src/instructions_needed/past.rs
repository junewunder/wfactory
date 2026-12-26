use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use serde_json::Value;

use super::named::inside;
use crate::report::shell::{self, RanIn};
use crate::report::{BASH_TOOL, EDIT_TOOLS, GREP_TOOL, KeptFile, READ_TOOL};

const SKILL_TOOL: &str = "Skill";
const SUBAGENTS_FOLDER: &str = "subagents";
const MOST_READERS: usize = 4;
const ONLY_NAMES_FILES: [&str; 17] = [
    "[", "[[", "basename", "cd", "dirname", "du", "echo", "fd", "file", "find", "ls", "printf",
    "readlink", "realpath", "stat", "test", "tree",
];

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
        by_session.entry(session_of(file)).or_default().push(file);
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

fn session_of(file: &KeptFile) -> PathBuf {
    let of_its_folder = file
        .path
        .ancestors()
        .find(|above| {
            above
                .file_name()
                .is_some_and(|name| name == SUBAGENTS_FOLDER)
        })
        .and_then(Path::parent);
    match (of_its_folder, &file.started_by) {
        (Some(session), _) => session.to_path_buf(),
        (None, Some(session)) if file.kept.by_subagent => file.path.with_file_name(session),
        _ => file.path.with_extension(""),
    }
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
        let RanIn { ran, folder, .. } = found;
        let program = ran.program.as_str();
        let mut paths = ran.reads();
        paths.extend(ran.searches_in());
        let only_names_files = ONLY_NAMES_FILES.contains(&program);
        if paths.is_empty() && !only_names_files {
            let named = ran.paths_named.iter().chain(&ran.read_from);
            paths.extend(named.filter(|path| path.contains(['/', '.'])).cloned());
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
            && !shell::only_reads(program, &args)
            && let Some(folder) = &folder
        {
            self.touch(folder, ".");
        }
        self.session.ran.insert(Ran {
            program: ran.program,
            args: ran.args,
        });
    }

    fn touch(&mut self, folder: &Path, path: &str) {
        let path = match (path.strip_prefix("~/"), &self.places.home) {
            (Some(rest), Some(home)) => home.join(rest),
            _ => folder.join(path),
        };
        let within = self.checkouts.iter().find_map(|top| inside(top, &path));
        self.session.touched.insert(match within {
            Some(path) => Touched::Inside(path),
            None => Touched::Outside(shell::normal(&path)),
        });
    }
}
