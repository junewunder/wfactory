use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use together::Note;
use wf::first_look::WorkTree;

use crate::left::names_of_stashes;
use crate::recap::{Commit, How, counted};
use crate::work::Changes;

use super::words::{Room, items};

const LETTERS_IN_A_FOLDER: usize = 10;
const BRANCHES: &str = "refs/heads/";
const REMOTE_BRANCHES: &str = "refs/remotes/";

pub struct Head {
    pub id: String,
    pub subject: String,
    pub remote: Option<String>,
}

pub struct Elsewhere {
    is_the_newest: bool,
    branch: Option<String>,
    commit: Head,
    folder: String,
}

pub struct Uncommitted {
    file: String,
    is_deleted: bool,
    is_its: bool,
}

pub struct Place {
    pub tree: WorkTree,
    branch: Option<String>,
    pub head: Option<Head>,
    uncommitted: Vec<Uncommitted>,
    ignored: Vec<String>,
    stashes: Vec<String>,
}

fn said(tree: &WorkTree, asked: &[&str]) -> anyhow::Result<String> {
    let answer = tree.git(asked, None, None)?;
    Ok(String::from_utf8_lossy(&answer).trim().to_owned())
}

fn without_a_sign_in(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let host_ends = rest.find('/').unwrap_or(rest.len());
    let Some(at) = rest[..host_ends].rfind('@') else {
        return url.to_owned();
    };
    let (signed_in_as, host) = (&rest[..at], &rest[at + 1..]);
    let user = signed_in_as.split(':').next().unwrap_or_default();
    match scheme {
        "ssh" => format!("{scheme}://{user}@{host}"),
        _ => format!("{scheme}://{host}"),
    }
}

fn as_seen_from_anywhere(url: &str, tree: &WorkTree) -> String {
    let before_a_slash = url.split('/').next().unwrap_or_default();
    match before_a_slash.contains(':') {
        true => without_a_sign_in(url),
        false => crate::work::settled(&tree.folder().join(url))
            .to_string_lossy()
            .into_owned(),
    }
}

fn names_that_hold(tree: &WorkTree, commit: &str, below: &str) -> anyhow::Result<String> {
    let format = "--format=%(refname)";
    said(tree, &["for-each-ref", "--contains", commit, format, below])
}

fn remote_that_has(tree: &WorkTree, commit: &str) -> anyhow::Result<Option<String>> {
    let holding = names_that_hold(tree, commit, REMOTE_BRANCHES)?;
    for remote in said(tree, &["remote"])?.lines() {
        let its = format!("{REMOTE_BRANCHES}{remote}/");
        if holding.lines().any(|name| name.starts_with(&its)) {
            let url = said(tree, &["remote", "get-url", remote])?;
            return Ok(Some(as_seen_from_anywhere(&url, tree)));
        }
    }
    Ok(None)
}

fn commit_in(tree: &WorkTree, named: &str) -> anyhow::Result<Option<Head>> {
    let named = format!("{named}^{{commit}}");
    let Ok(id) = said(tree, &["rev-parse", "--verify", "--quiet", &named]) else {
        return Ok(None);
    };
    Ok(Some(Head {
        subject: said(
            tree,
            &["log", "-1", "--no-show-signature", "--format=%s", &id],
        )?,
        remote: remote_that_has(tree, &id)?,
        id,
    }))
}

impl Head {
    fn copied(&self, folder: &str, is_on_a_branch: bool) -> String {
        let short: String = self.id.chars().take(LETTERS_IN_A_FOLDER).collect();
        let copy = format!("work-at-{short}");
        let from = self.remote.as_deref().unwrap_or(folder);
        let mut commands = vec![quoted(&["git", "clone", from, &copy])];
        if self.remote.is_none() && !is_on_a_branch {
            let any_commit = "protocol.version=2";
            commands.push(quoted(&[
                "git", "-C", &copy, "-c", any_commit, "fetch", "origin", &self.id,
            ]));
        }
        commands.push(quoted(&[
            "git", "-C", &copy, "checkout", "--detach", &self.id,
        ]));
        commands.join(" && ")
    }

    fn on_a_remote(&self) -> &'static str {
        match self.remote {
            Some(_) => "on a remote",
            None => "on no remote, only on this machine",
        }
    }
}

fn elsewhere_in(tree: &WorkTree, commit: &str) -> anyhow::Result<Option<Elsewhere>> {
    let Some(commit) = commit_in(tree, commit)? else {
        return Ok(None);
    };
    let holding = names_that_hold(tree, &commit.id, BRANCHES)?;
    let branch = holding.lines().next();
    Ok(Some(Elsewhere {
        is_the_newest: false,
        branch: branch
            .and_then(|name| name.strip_prefix(BRANCHES))
            .map(str::to_owned),
        commit,
        folder: tree.top.clone(),
    }))
}

pub fn commits_elsewhere(newest_first: &[Commit], places: &[Place]) -> Vec<Elsewhere> {
    let mut found: Vec<Elsewhere> = Vec::new();
    for (nth, commit) in newest_first.iter().enumerate() {
        let is_reached = places.iter().any(|place| {
            place.holds(&commit.id)
                || found
                    .iter()
                    .any(|newer| has_below(&place.tree, &newer.commit.id, &commit.id))
        });
        if is_reached {
            continue;
        }
        let known = places.iter().filter_map(|place| {
            elsewhere_in(&place.tree, &commit.id)
                .inspect_err(|error| {
                    tracing::warn!(name: "recap.commit_unread", error = format!("{error:#}"), "recap.commit_unread");
                })
                .ok()?
        });
        let best = known.min_by_key(|it| (it.commit.remote.is_none(), it.branch.is_none()));
        let is_the_newest = nth == 0;
        found.extend(
            best.filter(|it| is_the_newest || it.branch.is_some() || it.commit.remote.is_some())
                .map(|it| Elsewhere {
                    is_the_newest,
                    ..it
                }),
        );
    }
    found
}

fn has_below(tree: &WorkTree, newer: &str, older: &str) -> bool {
    said(tree, &["rev-list", "-1", older, "--not", newer]).is_ok_and(|missing| missing.is_empty())
}

impl Elsewhere {
    pub fn line(&self, room: Room) -> String {
        let which = match self.is_the_newest {
            true => "newest commit",
            false => "commit",
        };
        let branch = match &self.branch {
            Some(branch) => format!("on branch {branch}"),
            None => String::from(
                "on no branch here (a later one may have replaced it, and git may delete it in time)",
            ),
        };
        let Head { id, subject, .. } = &self.commit;
        format!(
            "- The session's {which} {id} ({}) is not in what the checkout has now. It is {branch}, and {}. To get a copy: {}",
            super::words::few(subject, room.words_of_an_item),
            self.commit.on_a_remote(),
            self.commit.copied(&self.folder, self.branch.is_some()),
        )
    }
}

fn ignored_among(tree: &WorkTree, files: &[&Path]) -> anyhow::Result<Vec<String>> {
    let named: Vec<&str> = files.iter().filter_map(|file| file.to_str()).collect();
    if named.is_empty() {
        return Ok(Vec::new());
    }
    let mut asked = vec![
        "ls-files",
        "--others",
        "--ignored",
        "--exclude-standard",
        "-z",
        "--",
    ];
    asked.extend(named);
    let answer = tree.git(&asked, None, None)?;
    Ok(String::from_utf8_lossy(&answer)
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}

fn uncommitted_in(tree: &WorkTree, its: &BTreeSet<&Path>) -> anyhow::Result<Vec<Uncommitted>> {
    let mut files: Vec<Uncommitted> = together::uncommitted(tree)?
        .into_iter()
        .map(|file| Uncommitted {
            is_deleted: file.symlink_metadata().is_err(),
            is_its: its.iter().any(|changed| changed.starts_with(&file)),
            file: below(tree, &file),
        })
        .collect();
    files.sort_by_key(|file| !file.is_its);
    Ok(files)
}

fn below(tree: &WorkTree, file: &Path) -> String {
    let below = file.strip_prefix(tree.folder()).unwrap_or(file);
    below.to_string_lossy().into_owned()
}

pub fn quoted(words: &[&str]) -> String {
    let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    lane::shell_join(&words)
}

impl std::fmt::Display for Uncommitted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let deleted = if self.is_deleted { " (deleted)" } else { "" };
        let others = match self.is_its {
            true => "",
            false => " (not seen changed by this session)",
        };
        write!(f, "{}{deleted}{others}", self.file)
    }
}

impl Place {
    pub fn of(tree: WorkTree, changes: &Changes, note: Option<&Note>) -> anyhow::Result<Place> {
        let changed = changes.files();
        let here = |file: &Path| file.starts_with(tree.folder());
        let its: BTreeSet<&Path> = changed
            .iter()
            .map(|(file, _)| *file)
            .filter(|file| here(file))
            .collect();
        let surely: Vec<PathBuf> = changed
            .iter()
            .filter(|(file, how)| *how == How::Changed && here(file))
            .filter_map(|(file, _)| Some(file.strip_prefix(tree.folder()).ok()?.to_path_buf()))
            .collect();
        let surely: Vec<&Path> = surely.iter().map(PathBuf::as_path).collect();
        let made = |id: &str| note.is_some_and(|note| note.stashes.iter().any(|it| it.id == id));
        let stashes = names_of_stashes(&tree)?
            .into_iter()
            .filter(|stash| made(&stash.id))
            .map(|stash| stash.id)
            .collect();
        Ok(Place {
            branch: together::branch(&tree)?,
            head: commit_in(&tree, "HEAD")?,
            uncommitted: uncommitted_in(&tree, &its)?,
            ignored: ignored_among(&tree, &surely)?,
            stashes,
            tree,
        })
    }

    pub fn holds(&self, commit: &str) -> bool {
        self.head.is_some() && has_below(&self.tree, "HEAD", commit)
    }

    pub fn lines(&self, room: Room) -> Vec<String> {
        let folder = self.tree.top.as_str();
        let branch = match &self.branch {
            Some(branch) => format!("on branch {branch}"),
            None => String::from("on no branch"),
        };
        let mut lines = Vec::new();
        match &self.head {
            None => lines.push(format!(
                "- Checkout {folder}, {branch}, which has no commit yet"
            )),
            Some(head) => {
                let subject = super::words::few(&head.subject, room.words_of_an_item);
                lines.push(format!(
                    "- Checkout {folder}, {branch}, at commit {} ({subject})",
                    head.id
                ));
                lines.push(format!(
                    "- That commit is {}. To get a copy: {}",
                    head.on_a_remote(),
                    head.copied(folder, true)
                ));
            }
        }
        if self.uncommitted.is_empty() {
            lines.push(String::from("- No file there is uncommitted"));
        } else {
            let all = counted(self.uncommitted.len() as u64, "uncommitted file");
            lines.push(format!(
                "- {all}: in no commit, these exist only here, in {folder}. A copy of the commit lacks them, so work there or copy them over"
            ));
            items(&mut lines, &self.uncommitted, 0, room);
            if self.uncommitted.len() > room.items {
                let asked = ["git", "-C", folder, "status", "--short", "-uall"];
                lines.push(format!("  - all of them: {}", quoted(&asked)));
            }
        }
        if !self.ignored.is_empty() {
            lines.push(format!(
                "- Changed by the session but ignored by git, so also only here, in {folder}"
            ));
            items(&mut lines, &self.ignored, 0, room);
        }
        if !self.stashes.is_empty() {
            lines.push(String::from(
                "- Stashed by the session, only here. To see what each holds",
            ));
            for id in self.stashes.iter().take(room.items) {
                let asked = ["git", "-C", folder, "stash", "show", "-p", "-u", id];
                lines.push(format!("  - {}", quoted(&asked)));
            }
            if self.stashes.len() > room.items {
                lines.push(format!("  - and {} more", self.stashes.len() - room.items));
            }
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::without_a_sign_in;

    #[test]
    fn an_address_loses_its_password_and_token_and_still_works() {
        for (url, told) in [
            (
                "https://a:t0ken@example.com/r.git",
                "https://example.com/r.git",
            ),
            (
                "https://t0ken@example.com/r.git",
                "https://example.com/r.git",
            ),
            ("https://example.com/r@2.git", "https://example.com/r@2.git"),
            (
                "ssh://git:pw@example.com/r.git",
                "ssh://git@example.com/r.git",
            ),
            ("git@example.com:a/r.git", "git@example.com:a/r.git"),
        ] {
            assert_eq!(without_a_sign_in(url), told);
        }
    }
}
