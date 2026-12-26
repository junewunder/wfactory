use std::path::{Path, PathBuf};

use super::printed::names_printed;
use super::services::{self, Ended};
use crate::backup::WF_REFS;
use crate::first_look::work_tree::{WorkTree, repository_of};
use crate::guard::{Asked, Edited, where_it_is_or_would_be};
use crate::hook::{Event, Moment};
use crate::report::shell::git::{self, GitWords, with_home};
use crate::report::shell::{
    FILLED_IN_LATER, Flags, Loop, Place, RanIn, commands_find_runs, flags, normal, typed,
};
use crate::scratch::is_in_a_scratch_folder;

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
const GIT_COPIES: [(&str, Flags, &str); 2] = [
    ("archive", flags("o", &["output"]), "output"),
    (
        "format-patch",
        flags("o", &["output-directory"]),
        "output-directory",
    ),
];
pub(super) const FIND: &str = "find";
const CHANGE_EACH_OPERAND: [&str; 7] =
    ["mkdir", "mv", "rm", "rmdir", "shred", "truncate", "unlink"];
const FIND_FLAGS_BEFORE_ITS_FOLDERS: [&str; 3] = ["-H", "-L", "-P"];
const LETTERS_BEFORE_A_VALUE: [char; 4] = ['S', 'g', 'm', 'o'];
const TAKE_A_FOLDER_FIRST: [&str; 4] = ["cp", "install", "ln", "mv"];
const TARGET_FOLDER: &str = "--target-directory";
const DEEPEST_FILLED_IN: usize = 3;
const PATHSPEC_MAGIC: char = ':';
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
    Cleaned(Cleaned),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleaned {
    args: Vec<String>,
    folder: PathBuf,
    covers: Vec<Cover>,
    only_here: bool,
    is_forced: bool,
    spares: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Cover {
    under: PathBuf,
    matched_by: Option<String>,
}

impl Cleaned {
    fn by(args: &[String], folder: &Path) -> Option<Cleaned> {
        let cleaning = git::cleaning(args)?;
        let inside = folder_of_git(GitWords::of(args).before, Some(folder))?;
        let covers = if cleaning.paths.is_empty() {
            vec![Cover {
                under: place(Some(&inside), ".")?,
                matched_by: None,
            }]
        } else {
            let covered = |word: &String| Cover::of(word, &inside);
            cleaning.paths.iter().filter_map(covered).collect()
        };
        cleaning.takes_ignored_files.then(|| Cleaned {
            args: args.to_vec(),
            folder: folder.to_path_buf(),
            covers,
            only_here: cleaning.paths.is_empty() && !cleaning.goes_into_folders,
            is_forced: cleaning.is_forced,
            spares: cleaning.spares,
        })
    }

    pub fn may_take_state(&self) -> bool {
        self.covers.iter().any(|cover| {
            super::is_kept_by_some_factory(&cover.under)
                || (!self.only_here && super::holds_a_state_dir(&cover.under))
        })
    }

    pub fn goes_over<'a>(
        &'a self,
        state_dir: &'a Path,
    ) -> impl Iterator<Item = (&'a Path, Option<&'a str>)> {
        self.covers.iter().filter_map(move |cover| {
            let there = if let Ok(inside) = cover.under.strip_prefix(state_dir) {
                if is_in_a_scratch_folder(inside) {
                    return None;
                }
                cover.under.as_path()
            } else if !self.only_here && state_dir.starts_with(&cover.under) {
                state_dir
            } else {
                return None;
            };
            let is_in_a_tree_wf_keeps =
                WorkTree::around(there).is_some_and(|tree| tree.folder().starts_with(state_dir));
            (!is_in_a_tree_wf_keeps).then_some((there, cover.matched_by.as_deref()))
        })
    }

    pub fn spares_by_its_words(&self, state_dir: &Path) -> bool {
        let names_it = |pattern: &String| {
            state_dir
                .file_name()
                .is_some_and(|name| name == pattern.trim_end_matches('/'))
        };
        let takes_some_back = self.spares.iter().any(|pattern| pattern.starts_with('!'));
        !takes_some_back && self.spares.iter().any(names_it)
    }

    pub fn takes_from(&self, state_dir: &Path, is_still_to_run: bool) -> anyhow::Result<bool> {
        for (there, matched_by) in self.goes_over(state_dir) {
            let is_taken = if is_still_to_run {
                let asked = (!self.only_here).then(|| {
                    matched_by
                        .map_or_else(|| there.to_string_lossy().into_owned(), ToOwned::to_owned)
                });
                git::would_clean_from(state_dir, &self.args, &self.folder, asked.as_slice())?
            } else {
                self.is_forced && self.spares.is_empty() && matched_by.is_none()
            };
            if is_taken {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Cover {
    fn of(word: &str, inside: &Path) -> Option<Cover> {
        if word.starts_with(PATHSPEC_MAGIC) {
            return Some(Cover {
                under: WorkTree::around(inside)?.folder().to_path_buf(),
                matched_by: Some(word.to_owned()),
            });
        }
        let is_a_pattern = word.contains(PATTERN_LETTERS);
        let named = if is_a_pattern {
            let folder = before_the_pattern(word);
            let folder = folder.trim_end_matches('*');
            if folder.is_empty() { "." } else { folder }.to_owned()
        } else {
            word.to_owned()
        };
        Some(Cover {
            under: place(Some(inside), &named)?,
            matched_by: is_a_pattern.then(|| word.to_owned()),
        })
    }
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

pub(super) fn place(folder: Option<&Path>, word: &str) -> Option<PathBuf> {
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
    let goes = |word: &str| place_that_goes(folder, &before_the_pattern(word));
    if CHANGE_EACH_OPERAND.contains(&program) {
        return operands.into_iter().filter_map(|word| goes(word)).collect();
    }
    if TAKE_A_FOLDER_FIRST.contains(&program)
        && let Some(into) = folder_named_first(args)
    {
        return place(folder, into).into_iter().collect();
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
        FIND if args.iter().any(|word| word == "-delete") => starting_folders(args)
            .iter()
            .filter_map(|word| goes(word))
            .collect(),
        _ => Vec::new(),
    }
}

fn folder_named_first(args: &[String]) -> Option<&str> {
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word == TARGET_FOLDER {
            return words.next().map(String::as_str);
        }
        if let Some(into) = word
            .strip_prefix(TARGET_FOLDER)
            .and_then(|rest| rest.strip_prefix('='))
        {
            return Some(into);
        }
        let letters = word
            .strip_prefix('-')
            .filter(|letters| !letters.starts_with('-'));
        if let Some((before, into)) = letters.and_then(|letters| letters.split_once('t'))
            && !before.contains(LETTERS_BEFORE_A_VALUE)
        {
            return if into.is_empty() {
                words.next().map(String::as_str)
            } else {
                Some(into)
            };
        }
    }
    None
}

pub(super) fn starting_folders(args: &[String]) -> Vec<&str> {
    let folders: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .skip_while(|word| FIND_FLAGS_BEFORE_ITS_FOLDERS.contains(word))
        .take_while(|word| !word.starts_with(['-', '(', '!']))
        .collect();
    if folders.is_empty() {
        vec!["."]
    } else {
        folders
    }
}

fn with_the_name_in(found: &RanIn, name: &str) -> Option<Vec<String>> {
    let stands_for_it = |word: &str| {
        let later = found.filled_in_later.iter().map(String::as_str);
        later
            .chain([FILLED_IN_LATER])
            .filter(|later| !later.is_empty())
            .fold(word.to_owned(), |word, later| word.replace(later, name))
    };
    let filled_in: Vec<String> = found
        .ran
        .args
        .iter()
        .map(|word| stands_for_it(word))
        .collect();
    (filled_in != found.ran.args).then_some(filled_in)
}

fn names_piped_into(found: &RanIn) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for before in &found.fed_by {
        let filled_in: Vec<Vec<String>> = names
            .iter()
            .filter_map(|name| with_the_name_in(before, name))
            .collect();
        let takes_the_names = !filled_in.is_empty();
        let calls = if takes_the_names {
            filled_in
        } else {
            vec![before.ran.args.clone()]
        };
        let program = before.ran.program.as_str();
        let printed: Option<Vec<Vec<String>>> = calls
            .iter()
            .map(|args| names_printed(program, args, before.folder.as_deref()))
            .collect();
        if let Some(printed) = printed {
            names = printed.concat();
        } else if takes_the_names {
            names.clear();
        }
    }
    names
}

pub(super) fn named_wholly(folder: Option<&Path>, word: &str) -> Option<String> {
    let there = place_that_goes(folder, &before_the_pattern(word))?;
    Some(there.to_string_lossy().into_owned())
}

struct FilledIn {
    command: String,
    folder: PathBuf,
}

fn with_the_names_it_is_given(found: &RanIn) -> Vec<FilledIn> {
    let nowhere = || PathBuf::from("/");
    let folder = found.folder.clone();
    if found.ran.program == FIND {
        let words: Vec<&str> = found.ran.args.iter().map(String::as_str).collect();
        let runs = commands_find_runs(&words);
        let starts: Vec<String> = starting_folders(&found.ran.args)
            .into_iter()
            .filter_map(|word| named_wholly(folder.as_deref(), word))
            .collect();
        let on = |start: &String| -> Vec<FilledIn> {
            let filled_in = runs.iter().map(|run| {
                let words: Vec<String> = run
                    .words
                    .iter()
                    .map(|word| word.replace(FILLED_IN_LATER, start))
                    .collect();
                FilledIn {
                    command: typed(&words.iter().map(String::as_str).collect::<Vec<_>>()),
                    folder: if run.runs_beside_what_it_finds {
                        PathBuf::from(start)
                    } else {
                        folder.clone().unwrap_or_else(nowhere)
                    },
                }
            });
            filled_in.collect()
        };
        return starts.iter().flat_map(on).collect();
    }
    names_piped_into(found)
        .iter()
        .filter_map(|name| {
            let args = with_the_name_in(found, name)?;
            let words: Vec<&str> = std::iter::once(&found.ran.program)
                .chain(&args)
                .map(String::as_str)
                .collect();
            Some(FilledIn {
                command: typed(&words),
                folder: folder.clone().unwrap_or_else(nowhere),
            })
        })
        .collect()
}

pub fn as_if_it_ran<T>(
    asked: &Asked<'_>,
    command: &str,
    folder: &Path,
    look: impl FnOnce(&Asked<'_>) -> T,
) -> Option<T> {
    let event = Event {
        moment: Moment::BeforeTool(asked.event.app.call_that_runs(command)),
        folder: folder.to_path_buf(),
        ..asked.event.clone()
    };
    let filled_in = Asked::of(&event, asked.answer_by)?;
    Some(look(&Asked {
        files_run: asked.files_run,
        up_to: asked.up_to,
        checkouts_then: asked.checkouts_then,
        ..filled_in
    }))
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

    fn copy_written(&self) -> Option<PathBuf> {
        let (_, flags, into) = GIT_COPIES
            .iter()
            .find(|(name, ..)| *name == self.words.name)?;
        let words: Vec<&str> = self.words.args.iter().map(String::as_str).collect();
        let (given, _) = flags.read_among_operands(&words);
        place(self.folder.as_deref(), given.value(&["o", into])?)
    }

    fn places_changed(&self) -> Vec<PathBuf> {
        let folder = self.folder.as_deref();
        let around = folder.and_then(WorkTree::around);
        let mut places = Vec::new();
        if let Some(tree) = &around {
            if let Some(copy) = self.copy_written() {
                places.push(copy);
            } else if !LEAVE_THE_WORK_TREE.contains(&self.words.name) {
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
        if git::only_looks(args) {
            return Vec::new();
        }
        let args = with_home(args, std::env::home_dir().as_deref());
        let words = GitWords::of(&args);
        let call = Git {
            folder: folder_of_git(words.before, folder),
            words,
            mentions_refs: whole.contains(WF_REFS.trim_end_matches('/')),
        };
        let refs = call.refs_moved().into_iter().map(Reach::Ref);
        let places = call.places_changed().into_iter().map(Reach::Place);
        let cleaned = folder.and_then(|folder| Cleaned::by(&args, folder));
        return refs
            .chain(places)
            .chain(cleaned.map(Reach::Cleaned))
            .collect();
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
    reaches_filling_in(asked, DEEPEST_FILLED_IN)
}

fn reaches_filling_in(asked: &Asked<'_>, times_left: usize) -> Vec<Reach> {
    let whole = asked.command_and_scripts().unwrap_or_default();
    let read = asked.read();
    let mut reaches = reaches_in(asked, &whole, &read.ran_in_folders, &read.loops, times_left);
    reaches.extend(asked.written().iter().filter_map(written_place));
    let mut each = Vec::new();
    for reach in reaches {
        if !each.contains(&reach) {
            each.push(reach);
        }
    }
    each
}

fn written_place(written: &Edited) -> Option<Reach> {
    if written.is_only_removed {
        place_that_goes(None, &written.named.to_string_lossy()).map(Reach::Place)
    } else {
        Some(Reach::Place(written.file.clone()))
    }
}

fn reaches_in(
    asked: &Asked<'_>,
    whole: &str,
    ran: &[RanIn],
    loops: &[Loop],
    times_left: usize,
) -> Vec<Reach> {
    let here = || ran.iter().filter(|found| found.place == Place::ThisMachine);
    let mut reaches: Vec<Reach> = here().flat_map(|found| reached_by(found, whole)).collect();
    let Some(times_left) = times_left.checked_sub(1) else {
        return reaches;
    };
    for FilledIn { command, folder } in here().flat_map(with_the_names_it_is_given) {
        let deeper = as_if_it_ran(asked, &command, &folder, |filled_in| {
            reaches_filling_in(filled_in, times_left)
        });
        reaches.extend(deeper.unwrap_or_default());
    }
    let bodies = loops
        .iter()
        .filter(|each| each.place == Place::ThisMachine)
        .flat_map(|each| each.with_list_filled_in(asked.sight()));
    for (body, written) in bodies {
        reaches.extend(reaches_in(asked, whole, &body.ran, &body.loops, times_left));
        for file in &written.named {
            let named = before_the_pattern(&file.to_string_lossy());
            let edited = Edited {
                is_only_removed: written.only_removed.contains(file),
                ..asked.edited(Path::new(&named))
            };
            reaches.extend(written_place(&edited));
        }
    }
    reaches
}
