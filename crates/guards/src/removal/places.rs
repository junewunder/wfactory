use std::collections::{BTreeSet, VecDeque};
use std::fs::DirEntry;
use std::path::{Path, PathBuf};

use wf::guard::where_it_is_or_would_be;

use super::words::Target;
use crate::git::{Git, fields, path_of};
use crate::git_words::named;
use crate::switch_off::checkout_around;

pub const MOST_ENTRIES_READ: usize = 5_000;
const MOST_REPOSITORIES_ASKED: usize = 20;
const MOST_COMMITS_NAMED: usize = 5;
const ENTRIES_NAMED: usize = 5;
const GIT_FOLDER: &str = ".git";
const HEAD: &str = "HEAD";
const STASH: &str = "refs/stash";
const HELD_BY_A_BARE_REPOSITORY: [&str; 3] = [HEAD, "objects", "refs"];
const GIT_LOOKS_NO_HIGHER_THAN: &str = "GIT_CEILING_DIRECTORIES";

pub struct Protected {
    places: Vec<(PathBuf, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub inside: PathBuf,
    pub folder: PathBuf,
}

pub struct Search {
    to_check: VecDeque<Repository>,
    to_read: VecDeque<Repository>,
    entries_left: usize,
    repositories_left: usize,
}

impl Protected {
    pub fn around(home: Option<PathBuf>, folders: &[PathBuf]) -> Protected {
        let mut places = Vec::new();
        if let Some(home) = home.filter(|home| home.is_absolute()) {
            places.push((
                where_it_is_or_would_be(&home),
                String::from("the home folder"),
            ));
        }
        for folder in folders {
            let Some(top) = checkout_around(&where_it_is_or_would_be(folder)) else {
                continue;
            };
            if places.iter().any(|(held, _)| *held == top) {
                continue;
            }
            let git_folder = top.join(GIT_FOLDER);
            let asks = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
            let shared = Git::new(&top, &asks).bytes().ok();
            places.push((top, String::from("the checkout of this session")));
            let what = "the git folder of this session's checkout, with its commits";
            let shared = shared.map(|answer| {
                let answer = path_of(answer.strip_suffix(b"\n").unwrap_or(&answer));
                where_it_is_or_would_be(&answer)
            });
            for git_folder in shared.into_iter().chain([git_folder]) {
                places.push((git_folder, String::from(what)));
            }
        }
        Protected { places }
    }

    fn held_at(&self, place: &Path) -> Option<String> {
        if place.parent().is_none() {
            return Some(String::from("the root of this machine's files"));
        }
        if let Some((_, what)) = self.places.iter().find(|(held, _)| held == place) {
            return Some(what.clone());
        }
        self.places
            .iter()
            .find(|(held, _)| held.starts_with(place))
            .map(|(held, what)| format!("a folder above {what}, {}", held.display()))
    }

    pub fn holds(&self, place: &Path) -> Option<String> {
        self.held_at(place)
            .map(|what| format!("{} is {what}. {}", place.display(), what_is_in(place)))
    }
}

fn place_named(path: &Path, follows_a_link: bool) -> PathBuf {
    if path.file_name().is_some() && !follows_a_link {
        os::where_it_is_even_if_a_link(path)
    } else {
        where_it_is_or_would_be(path)
    }
}

pub fn place_removed(path: &Path, follows_a_link: bool) -> Option<PathBuf> {
    let place = place_named(path, follows_a_link);
    let about = place.symlink_metadata().ok()?;
    (!about.is_symlink()).then_some(place)
}

pub fn may_have_removed_what_is_held(
    targets: Vec<Target>,
    folder: &Path,
    root: Option<&Path>,
) -> bool {
    let folder = where_it_is_or_would_be(folder);
    let home = std::env::home_dir().map(|home| where_it_is_or_would_be(&home));
    let temporary =
        [std::env::temp_dir(), PathBuf::from("/tmp")].map(|dir| where_it_is_or_would_be(&dir));
    let mut scratch = BTreeSet::new();
    for target in targets.into_iter().flat_map(Target::filled_in) {
        let Target::Path {
            path,
            follows_a_link,
        } = target
        else {
            return true;
        };
        let place = place_named(&path, follows_a_link);
        if folder.starts_with(&place)
            || home.as_ref().is_some_and(|home| home.starts_with(&place))
            || place.ends_with(GIT_FOLDER)
        {
            return true;
        }
        if place.starts_with(&folder) {
            continue;
        }
        if !looks_like_scratch(&place, &temporary) {
            return true;
        }
        scratch.insert(place);
    }
    if scratch.is_empty() {
        return false;
    }
    let checkouts = std::iter::once(folder.as_path())
        .chain(root)
        .filter_map(checkout_around)
        .collect::<BTreeSet<_>>();
    checkouts
        .iter()
        .any(|checkout| may_contain_a_work_tree(&scratch, checkout))
}

fn looks_like_scratch(place: &Path, temporary: &[PathBuf]) -> bool {
    for folder in place.ancestors() {
        if temporary.iter().any(|dir| dir == folder) {
            return folder != place && folder.parent().is_some();
        }
        if folder.ends_with(GIT_FOLDER) || os::has_checkout(folder) {
            return false;
        }
    }
    false
}

fn may_contain_a_work_tree(places: &BTreeSet<PathBuf>, checkout: &Path) -> bool {
    let Ok(listed) = Git::new(checkout, &["worktree", "list", "--porcelain", "-z"]).bytes() else {
        return true;
    };
    fields(&listed)
        .filter_map(|field| field.strip_prefix(b"worktree "))
        .map(path_of)
        .any(|tree| tree.ancestors().any(|place| places.contains(place)))
}

pub fn what_is_in(place: &Path) -> String {
    let Ok(entries) = place.read_dir() else {
        return if place.symlink_metadata().is_ok() {
            String::from("It is no folder that can be read.")
        } else {
            String::from("Nothing is there now.")
        };
    };
    let mut names: Vec<String> = entries
        .flatten()
        .take(MOST_ENTRIES_READ)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let count = names.len();
    if count == 0 {
        return String::from("It is empty.");
    }
    let at_least = if count == MOST_ENTRIES_READ {
        "at least "
    } else {
        ""
    };
    let more = count.saturating_sub(ENTRIES_NAMED);
    names.truncate(ENTRIES_NAMED);
    if more > 0 {
        names.push(format!("and {more} more"));
    }
    format!("In it: {at_least}{count} ({}).", names.join(", "))
}

impl Search {
    pub fn through(places: Vec<PathBuf>, most_entries: usize) -> Search {
        let to_check = places
            .into_iter()
            .map(|place| Repository {
                folder: place.clone(),
                inside: place,
            })
            .collect();
        Search {
            to_check,
            to_read: VecDeque::new(),
            entries_left: most_entries,
            repositories_left: MOST_REPOSITORIES_ASKED,
        }
    }

    #[cfg(test)]
    pub fn entries_left(&self) -> usize {
        self.entries_left
    }

    fn checked(&mut self, mut found: Repository) -> Option<Repository> {
        if found.folder.ends_with(GIT_FOLDER) {
            found.folder.pop();
            return Some(found);
        }
        let folder = &found.folder;
        let is_a_checkout = os::has_checkout(folder) || folder.join(GIT_FOLDER).is_symlink();
        let is_bare = HELD_BY_A_BARE_REPOSITORY
            .iter()
            .all(|name| folder.join(name).exists());
        if !is_bare {
            self.to_read.push_back(found.clone());
        }
        (is_a_checkout || is_bare).then_some(found)
    }

    fn read(&mut self, around: &Repository) {
        let Ok(entries) = around.folder.read_dir() else {
            return;
        };
        let entries: Vec<DirEntry> = entries.take(self.entries_left).flatten().collect();
        self.entries_left -= entries.len();
        self.to_check.extend(
            entries
                .into_iter()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .filter(|entry| entry.file_name() != GIT_FOLDER)
                .map(|entry| Repository {
                    inside: around.inside.clone(),
                    folder: entry.path(),
                }),
        );
    }
}

impl Iterator for Search {
    type Item = Repository;

    fn next(&mut self) -> Option<Repository> {
        while self.repositories_left > 0 {
            if let Some(next) = self.to_check.pop_front() {
                if let Some(found) = self.checked(next) {
                    self.repositories_left -= 1;
                    return Some(found);
                }
            } else if self.entries_left > 0 {
                let around = self.to_read.pop_front()?;
                self.read(&around);
            } else {
                return None;
            }
        }
        None
    }
}

pub fn work_found_nowhere_else(repository: &Path) -> anyhow::Result<Option<String>> {
    let git = |args: &[&str]| {
        let around = repository.parent().unwrap_or(repository);
        Git::new(repository, args).env(GIT_LOOKS_NO_HIGHER_THAN, around)
    };
    let git_folder = repository.join(GIT_FOLDER).symlink_metadata().ok();
    let mut held = Vec::new();
    if git_folder.is_some() {
        let status = [
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=normal",
        ];
        let answer = git(&status).bytes()?;
        let files: Vec<PathBuf> = fields(&answer)
            .filter_map(|entry| entry.get(3..))
            .map(path_of)
            .collect();
        if !files.is_empty() {
            let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
            held.push(format!("uncommitted files ({})", named(&files)));
        }
    }
    let shares_its_commits = git_folder.is_some_and(|about| about.is_file());
    let has = |revision: &str| -> anyhow::Result<bool> {
        let asks = ["rev-parse", "--verify", "--quiet", revision];
        Ok(git(&asks).bytes_or_none_at_exit_1()?.is_some())
    };
    let at_most = format!("--max-count={}", MOST_COMMITS_NAMED + 1);
    let mut log = vec!["log", "--no-show-signature", "--format=%h %s", &at_most];
    if has(HEAD)? {
        log.push(HEAD);
    }
    if !shares_its_commits {
        log.push("--branches");
        if has(STASH)? {
            log.push(STASH);
        }
    }
    let names_a_revision = log.len() > 4;
    log.extend(["--not", "--remotes", "--"]);
    if names_a_revision {
        let answer = git(&log).text()?;
        let mut commits: Vec<&str> = answer.lines().collect();
        if commits.len() > MOST_COMMITS_NAMED {
            commits.truncate(MOST_COMMITS_NAMED);
            commits.push("and more");
        }
        if !commits.is_empty() {
            held.push(format!(
                "commits found on no remote ({})",
                commits.join(", ")
            ));
        }
    }
    Ok((!held.is_empty()).then(|| {
        format!(
            "the repository or work tree {} holds {}",
            repository.display(),
            held.join(" and ")
        )
    }))
}
