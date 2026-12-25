use std::collections::VecDeque;
use std::fs::DirEntry;
use std::path::{Path, PathBuf};

use wf::guard::where_it_is_or_would_be;

use crate::git::{Git, fields, path_of};
use crate::git_words::named;
use crate::switch_off::checkout_around;

const MOST_ENTRIES_READ: usize = 5_000;
const MOST_REPOSITORIES_ASKED: usize = 20;
const MOST_COMMITS_NAMED: usize = 5;
const ENTRIES_NAMED: usize = 5;
const GIT_FOLDER: &str = ".git";
const HEAD: &str = "HEAD";
const STASH: &str = "refs/stash";
const HELD_BY_A_BARE_REPOSITORY: [&str; 3] = [HEAD, "objects", "refs"];
const GIT_LOOKS_NO_HIGHER_THAN: &str = "GIT_CEILING_DIRECTORIES";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    HoldsTheSession,
    HoldsWorkFoundNowhereElse,
}

#[derive(Debug)]
pub struct Held {
    pub why: Why,
    pub in_words: String,
}

pub struct Protected {
    places: Vec<(PathBuf, String)>,
}

pub struct Looked {
    pub repositories: Vec<PathBuf>,
    pub entries_read: usize,
}

impl Protected {
    pub fn around(home: Option<PathBuf>, folders: &[&Path]) -> Protected {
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

    pub fn holds(&self, path: &Path, follows_a_link: bool) -> anyhow::Result<Option<Held>> {
        let place = match (path.parent(), path.file_name()) {
            (Some(folder), Some(name)) if !follows_a_link => {
                where_it_is_or_would_be(folder).join(name)
            }
            _ => where_it_is_or_would_be(path),
        };
        let Ok(about) = place.symlink_metadata() else {
            return Ok(None);
        };
        if about.is_symlink() {
            return Ok(None);
        }
        if let Some(what) = self.held_at(&place) {
            return Ok(Some(Held {
                why: Why::HoldsTheSession,
                in_words: format!("{} is {what}. {}", place.display(), what_is_in(&place)),
            }));
        }
        let mut first_failure = None;
        let mut found = Vec::new();
        for repository in repositories_in(&place, MOST_ENTRIES_READ).repositories {
            match work_found_nowhere_else(&repository) {
                Ok(work) => found.extend(work),
                Err(error) => {
                    first_failure.get_or_insert(error);
                }
            }
        }
        match first_failure {
            Some(error) if found.is_empty() => Err(error),
            _ if found.is_empty() => Ok(None),
            _ => Ok(Some(Held {
                why: Why::HoldsWorkFoundNowhereElse,
                in_words: format!(
                    "{}: {}. {}",
                    place.display(),
                    found.join("; "),
                    what_is_in(&place)
                ),
            })),
        }
    }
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

pub fn repositories_in(place: &Path, most_entries: usize) -> Looked {
    let mut looked = Looked {
        repositories: Vec::new(),
        entries_read: 0,
    };
    if place.ends_with(GIT_FOLDER) {
        looked
            .repositories
            .extend(place.parent().map(Path::to_path_buf));
        return looked;
    }
    let mut folders = VecDeque::from([place.to_path_buf()]);
    while let Some(folder) = folders.pop_front() {
        let left = most_entries - looked.entries_read;
        if left == 0 || looked.repositories.len() == MOST_REPOSITORIES_ASKED {
            break;
        }
        let is_a_checkout = folder.join(GIT_FOLDER).symlink_metadata().is_ok();
        let is_bare = HELD_BY_A_BARE_REPOSITORY
            .iter()
            .all(|name| folder.join(name).exists());
        if is_a_checkout || is_bare {
            looked.repositories.push(folder.clone());
        }
        if is_bare {
            continue;
        }
        let Ok(entries) = folder.read_dir() else {
            continue;
        };
        let entries: Vec<DirEntry> = entries.take(left).flatten().collect();
        looked.entries_read += entries.len();
        folders.extend(
            entries
                .into_iter()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .filter(|entry| entry.file_name() != GIT_FOLDER)
                .map(|entry| entry.path()),
        );
    }
    looked
}

fn work_found_nowhere_else(repository: &Path) -> anyhow::Result<Option<String>> {
    let git = |args: &[&str]| {
        let around = repository.parent().unwrap_or(repository);
        Git::new(repository, args).env(GIT_LOOKS_NO_HIGHER_THAN, around)
    };
    let git_folder = repository.join(GIT_FOLDER).symlink_metadata().ok();
    let mut held = Vec::new();
    if git_folder.is_some() {
        let status = ["status", "--porcelain=v1", "-z", "--no-renames"];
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
