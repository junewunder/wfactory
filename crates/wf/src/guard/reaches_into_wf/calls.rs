use std::path::{Path, PathBuf};

use super::services::{self, Ended};
use crate::backup::WF_REFS;
use crate::first_look::work_tree::{WorkTree, repository_of};
use crate::guard::{Asked, where_it_is_or_would_be};
use crate::report::shell::git::{GitWords, is_read_only, with_home};
use crate::report::shell::{RanIn, normal};

const SQLITE: &str = "sqlite3";
const ONLY_READS: &str = "readonly";
const SQLITE_FLAGS_WITH_A_VALUE: [&str; 9] = [
    "cmd",
    "escape",
    "init",
    "maxsize",
    "mmap",
    "newline",
    "nullvalue",
    "separator",
    "vfs",
];
const SQLITE_FLAGS_WITH_TWO_VALUES: [&str; 2] = ["lookaside", "pagecache"];
const URI: &str = "file:";
const URI_ONLY_READS: [&str; 3] = ["mode=ro", "immutable=1", "mode=memory"];

const GIT: &str = "git";
const FIND: &str = "find";
const CHANGE_EACH_OPERAND: [&str; 7] =
    ["mkdir", "mv", "rm", "rmdir", "shred", "truncate", "unlink"];
const CHANGE_THE_LAST_OPERAND: [&str; 4] = ["cp", "install", "ln", "rsync"];
const PATTERN_LETTERS: [char; 4] = ['*', '?', '[', '{'];
const LEAVE_THE_WORK_TREE: [&str; 3] = ["fetch", "ls-remote", "worktree"];
const BRANCHES: &str = "refs/heads/";
const HEAD_NAMES_A_REF: &str = "ref:";
const LINKED_TREES: &str = "worktrees";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    Service(Ended),
    Ref(MovedRef),
    Database(PathBuf),
    Place(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedRef {
    pub name: Option<String>,
    pub folder: Option<PathBuf>,
    pub is_on_a_remote: bool,
}

pub fn is_known_only_when_it_runs(word: &str) -> bool {
    word.contains(['$', '`']) || word.contains("{}")
}

fn place(folder: Option<&Path>, word: &str) -> Option<PathBuf> {
    let word = with_home(&[word.to_owned()], std::env::home_dir().as_deref()).remove(0);
    let path = Path::new(&word);
    if word.is_empty() || is_known_only_when_it_runs(&word) {
        return None;
    }
    let whole = if path.is_absolute() {
        path.to_path_buf()
    } else {
        folder?.join(path)
    };
    Some(where_it_is_or_would_be(&normal(&whole)))
}

fn place_that_goes(folder: Option<&Path>, word: &str) -> Option<PathBuf> {
    let upper = word.trim_end_matches('/');
    match upper.rsplit_once('/') {
        Some((above, name)) if !above.is_empty() && !matches!(name, "." | "..") => {
            Some(place(folder, above)?.join(name))
        }
        None if !matches!(upper, "." | ".." | "~") => Some(place(folder, ".")?.join(upper)),
        _ => place(folder, word),
    }
}

fn before_the_pattern(word: &str) -> String {
    match word.find(PATTERN_LETTERS) {
        Some(at) => {
            let folder = word[..at].rfind('/').map_or("", |slash| &word[..=slash]);
            format!("{folder}*")
        }
        None => word.to_owned(),
    }
}

fn opened_to_write(args: &[String], folder: Option<&Path>) -> Option<PathBuf> {
    let mut file = None;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let Some(flag) = word.strip_prefix('-') else {
            file = file.or(Some(word));
            continue;
        };
        let flag = flag.trim_start_matches('-');
        if flag == ONLY_READS {
            return None;
        }
        if SQLITE_FLAGS_WITH_A_VALUE.contains(&flag) {
            words.next();
        } else if SQLITE_FLAGS_WITH_TWO_VALUES.contains(&flag) {
            words.nth(1);
        }
    }
    let file = file?;
    let Some(uri) = file.strip_prefix(URI) else {
        return place(folder, file);
    };
    let (path, asks) = uri.split_once('?').unwrap_or((uri, ""));
    if asks.split('&').any(|ask| URI_ONLY_READS.contains(&ask)) {
        return None;
    }
    let path = match path.strip_prefix("//") {
        Some(after) => &after[after.find('/')?..],
        None => path,
    };
    place(folder, path)
}

fn places_changed(program: &str, args: &[String], folder: Option<&Path>) -> Vec<PathBuf> {
    let is_an_operand =
        |word: &&String| !word.starts_with('-') && !word.bytes().all(|byte| byte.is_ascii_digit());
    let operands: Vec<&String> = args.iter().filter(is_an_operand).collect();
    let goes = |word: &String| place_that_goes(folder, &before_the_pattern(word));
    if CHANGE_EACH_OPERAND.contains(&program) {
        return operands.into_iter().filter_map(goes).collect();
    }
    if CHANGE_THE_LAST_OPERAND.contains(&program) && operands.len() > 1 {
        let into = operands.last().and_then(|word| place(folder, word));
        return into.into_iter().collect();
    }
    match program {
        "dd" => args
            .iter()
            .filter_map(|word| place(folder, word.strip_prefix("of=")?))
            .collect(),
        FIND if args.iter().any(|word| word == "-delete") => args
            .iter()
            .take_while(|word| !word.starts_with(['-', '(', '!']))
            .filter_map(goes)
            .collect(),
        _ => Vec::new(),
    }
}

fn folder_of_git(before: &[String], folder: Option<&Path>) -> Option<PathBuf> {
    let mut at = folder.map(Path::to_path_buf);
    let mut words = before.iter();
    while let Some(word) = words.next() {
        let named = if word == "-C" || word == "--work-tree" {
            words.next().map(String::as_str)
        } else if word == "-c" || word == "--git-dir" {
            words.next();
            None
        } else {
            word.strip_prefix("--work-tree=")
        };
        if let Some(named) = named {
            at = place(at.as_deref(), named);
        }
    }
    at
}

fn after_the_message<'a>(args: &'a [String], takes_a_value: &[&str]) -> Vec<&'a str> {
    let mut operands = Vec::new();
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        if takes_a_value.contains(&word) {
            words.next();
        } else if !word.starts_with('-') {
            operands.push(word);
        }
    }
    operands
}

struct Git<'a> {
    words: GitWords<'a>,
    folder: Option<PathBuf>,
    mentions_refs: bool,
}

impl Git<'_> {
    fn has(&self, flags: &[&str]) -> bool {
        self.words
            .args
            .iter()
            .any(|word| flags.contains(&word.as_str()))
    }

    fn refs_moved(&self) -> Vec<MovedRef> {
        let moved = |name: Option<&str>, is_on_a_remote| MovedRef {
            name: name.map(str::to_owned),
            folder: self.folder.clone(),
            is_on_a_remote,
        };
        let is_wfs = |name: &str| name.starts_with(WF_REFS);
        let args = self.words.args;
        match self.words.name {
            "update-ref" | "symbolic-ref" => {
                let name = after_the_message(args, &["-m"]).first().copied();
                match name.filter(|name| !is_known_only_when_it_runs(name)) {
                    Some(name) if is_wfs(name) => vec![moved(Some(name), false)],
                    None if self.mentions_refs => vec![moved(None, false)],
                    _ => Vec::new(),
                }
            }
            name @ ("push" | "fetch") => {
                let is_push = name == "push";
                let deletes = is_push && self.has(&["-d", "--delete"]);
                let into = |word: &str| {
                    let (_, into) = word.rsplit_once(':').unwrap_or(("", word));
                    let writes = word.contains(':') || deletes || is_push;
                    (writes && is_wfs(into.trim_start_matches('+')))
                        .then(|| moved(Some(into.trim_start_matches('+')), is_push))
                };
                args.iter().filter_map(|word| into(word)).collect()
            }
            _ => Vec::new(),
        }
    }

    fn branch_changed(&self) -> Vec<&str> {
        match self.words.name {
            "branch" => {
                let operands = after_the_message(self.words.args, &["-u", "--set-upstream-to"]);
                if self.has(&["-d", "-D", "--delete"]) {
                    operands
                } else if self.has(&["-m", "-M", "--move", "-f", "--force"]) {
                    operands.into_iter().take(1).collect()
                } else {
                    Vec::new()
                }
            }
            "update-ref" => after_the_message(self.words.args, &["-m"])
                .first()
                .and_then(|name| name.strip_prefix(BRANCHES))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        }
    }

    fn places_changed(&self) -> Vec<PathBuf> {
        let folder = self.folder.as_deref();
        let around = folder.and_then(WorkTree::around);
        let mut places = Vec::new();
        if let Some(tree) = &around {
            if !LEAVE_THE_WORK_TREE.contains(&self.words.name) {
                places.push(tree.folder().to_path_buf());
            }
            for branch in self.branch_changed() {
                places.extend(tree_that_has_out(branch, tree.folder()));
            }
        }
        if let ("worktree", Some((act, named))) = (self.words.name, self.words.args.split_first())
            && ["add", "move", "remove"].contains(&act.as_str())
        {
            let operands = after_the_message(named, &["-b", "-B", "--reason"]);
            places.extend(operands.iter().filter_map(|word| place(folder, word)));
        }
        places
    }
}

fn tree_that_has_out(branch: &str, top: &Path) -> Option<PathBuf> {
    let linked = repository_of(top)?.join(LINKED_TREES).read_dir().ok()?;
    linked.flatten().map(|entry| entry.path()).find_map(|tree| {
        let head = std::fs::read_to_string(tree.join("HEAD")).ok()?;
        let out = head.strip_prefix(HEAD_NAMES_A_REF)?.trim();
        if out.strip_prefix(BRANCHES) != Some(branch) {
            return None;
        }
        let git_file = std::fs::read_to_string(tree.join("gitdir")).ok()?;
        Some(where_it_is_or_would_be(
            Path::new(git_file.trim()).parent()?,
        ))
    })
}

fn reached_by(found: &RanIn, whole: &str) -> Vec<Reach> {
    let (program, args) = (found.ran.program.as_str(), found.ran.args.as_slice());
    let folder = found.folder.as_deref();
    if program == GIT {
        if is_read_only(args) {
            return Vec::new();
        }
        let args = with_home(args, std::env::home_dir().as_deref());
        let words = GitWords::of(&args);
        let git = Git {
            folder: folder_of_git(words.before, folder),
            words,
            mentions_refs: whole.contains(WF_REFS.trim_end_matches('/')),
        };
        let refs = git.refs_moved().into_iter().map(Reach::Ref);
        let places = git.places_changed().into_iter().map(Reach::Place);
        return refs.chain(places).collect();
    }
    if program == SQLITE {
        let database = opened_to_write(args, folder).map(Reach::Database);
        return database.into_iter().collect();
    }
    let services = services::ended_by(program, args, whole.contains(os::JOB_PREFIX));
    let places = places_changed(program, args, folder);
    services
        .into_iter()
        .map(Reach::Service)
        .chain(places.into_iter().map(Reach::Place))
        .collect()
}

pub fn reaches(asked: &Asked<'_>) -> Vec<Reach> {
    let whole = asked.command_and_scripts().unwrap_or_default();
    let mut reaches: Vec<Reach> = asked
        .ran_in_folders()
        .iter()
        .flat_map(|found| reached_by(found, &whole))
        .collect();
    for written in asked.written() {
        let place = if written.is_only_removed {
            place_that_goes(None, &written.named.to_string_lossy())
        } else {
            Some(written.file.clone())
        };
        reaches.extend(place.map(Reach::Place));
    }
    let mut each = Vec::new();
    for reach in reaches {
        if !each.contains(&reach) {
            each.push(reach);
        }
    }
    each
}
