use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::git::{Git, checked_out_in, commit_read_in, fields, path_of};

pub const BRANCHES: &str = "refs/heads/";
pub const REMOTE_BRANCHES: &str = "refs/remotes/";
const HEAD: &str = "HEAD";
pub const USUAL_DEFAULTS: [&str; 2] = ["main", "master"];
const PUSHED_FROM_HERE: &str = "update by push";
const IN_FIELDS: &str = "--format=%h%x1f%an%x1f%s";
const BETWEEN_FIELDS: char = '\u{1f}';
const NO_PROTOCOL: &str = "none";
const USED_FOR: [&str; 2] = [" (fetch)", " (push)"];
const IN_THE_FILE_SYSTEM: &str = "file://";
const NO_LAZY_FETCH_ENV: &str = "GIT_NO_LAZY_FETCH";

pub struct CloneHere {
    pub folder: PathBuf,
    remotes: OnceCell<Vec<String>>,
    checked_out: OnceCell<Option<String>>,
    commits_named: RefCell<BTreeMap<String, Option<String>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultOf {
    pub remote: String,
    pub branch: String,
}

pub struct Tracked {
    pub full_name: String,
    pub short_name: String,
    pub tip: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub author: String,
    pub title: String,
}

impl CloneHere {
    pub fn at(folder: &Path) -> CloneHere {
        CloneHere {
            folder: folder.to_owned(),
            remotes: OnceCell::new(),
            checked_out: OnceCell::new(),
            commits_named: RefCell::default(),
        }
    }

    pub fn git(&self, args: &[&str]) -> Git<'_> {
        Git::new(&self.folder, args)
            .env(lane::GIT_PROTOCOLS_ENV, NO_PROTOCOL)
            .env(NO_LAZY_FETCH_ENV, "1")
    }

    pub fn lines(&self, args: &[&str]) -> anyhow::Result<Vec<String>> {
        Ok(lines_of(&self.git(args).bytes()?))
    }

    pub fn commit(&self, revision: &str) -> anyhow::Result<Option<String>> {
        if let Some(known) = self.commits_named.borrow().get(revision) {
            return Ok(known.clone());
        }
        let commit = self.commit_git_finds(revision)?;
        let mut known = self.commits_named.borrow_mut();
        known.insert(revision.to_owned(), commit.clone());
        Ok(commit)
    }

    fn commit_git_finds(&self, revision: &str) -> anyhow::Result<Option<String>> {
        if let Some(commit) = commit_read_in(&self.folder, revision) {
            return Ok(Some(commit));
        }
        let asked = format!("{revision}^{{commit}}");
        let args = [
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &asked,
        ];
        let answer = self.git(&args).bytes_or_none_at_exit_1()?;
        Ok(answer.and_then(|answer| lines_of(&answer).pop()))
    }

    pub fn default_branches(&self, remote: &str) -> anyhow::Result<Vec<String>> {
        let told = self.default_of_each_remote()?;
        if let Some(own) = told.iter().find(|default| default.remote == remote) {
            return Ok(vec![own.branch.clone()]);
        }
        Ok(told
            .into_iter()
            .map(|default| default.branch)
            .chain(USUAL_DEFAULTS.map(str::to_owned))
            .collect())
    }

    pub fn default_of_each_remote(&self) -> anyhow::Result<Vec<DefaultOf>> {
        let every = format!("{REMOTE_BRANCHES}**/{HEAD}");
        let heads = self.lines(&["for-each-ref", "--format=%(refname) %(symref)", &every])?;
        Ok(heads
            .iter()
            .filter_map(|line| {
                let (head, to) = line.split_once(' ')?;
                let of_the_remote = head.strip_suffix(HEAD)?;
                Some(DefaultOf {
                    remote: of_the_remote
                        .strip_prefix(REMOTE_BRANCHES)?
                        .strip_suffix('/')?
                        .to_owned(),
                    branch: to.strip_prefix(of_the_remote)?.to_owned(),
                })
            })
            .collect())
    }

    pub fn has_a_remote(&self) -> anyhow::Result<bool> {
        Ok(!self.remotes()?.is_empty())
    }

    pub fn remotes(&self) -> anyhow::Result<&[String]> {
        if let Some(known) = self.remotes.get() {
            return Ok(known);
        }
        let asked = self.lines(&["remote"])?;
        Ok(self.remotes.get_or_init(|| asked))
    }

    pub fn remotes_at(&self, named: &str) -> anyhow::Result<Vec<String>> {
        if self.remotes()?.iter().any(|remote| remote == named) {
            return Ok(vec![named.to_owned()]);
        }
        let as_git_reads_it = self.lines(&["ls-remote", "--get-url", named])?;
        let wanted: Vec<String> = as_git_reads_it
            .iter()
            .map(String::as_str)
            .chain([named])
            .map(|address| self.place_at(address))
            .collect();
        let mut found = Vec::new();
        for line in self.lines(&["remote", "-v"])? {
            let Some((remote, address)) = line.split_once('\t') else {
                continue;
            };
            let address = USED_FOR
                .iter()
                .find_map(|used| address.rsplit_once(used))
                .map_or(address, |(address, _)| address);
            if wanted.contains(&self.place_at(address)) && !found.iter().any(|had| had == remote) {
                found.push(remote.to_owned());
            }
        }
        Ok(found)
    }

    fn place_at(&self, address: &str) -> String {
        let path = address.strip_prefix(IN_THE_FILE_SYSTEM).unwrap_or(address);
        if let Ok(folder) = self.folder.join(path).canonicalize() {
            return folder.display().to_string();
        }
        let (address, is_a_url) = match address.split_once("://") {
            Some((_, address)) => (address, true),
            None => (address, false),
        };
        let (host, path) = match address.split_once(if is_a_url { '/' } else { ':' }) {
            Some((host, path)) if !host.contains('/') => (host, path),
            _ => return without_the_ending(address).to_owned(),
        };
        let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
        format!("{host}/{}", without_the_ending(path))
    }

    pub fn tracked_by_a_remote(&self, branch: &str) -> anyhow::Result<Option<String>> {
        let mut found = Vec::new();
        for remote in self.remotes()? {
            if self
                .commit(&format!("{REMOTE_BRANCHES}{remote}/{branch}"))?
                .is_some()
            {
                found.push(remote.clone());
            }
        }
        if found.len() > 1 {
            let preferred = self.setting("checkout.defaultRemote")?;
            found.retain(|remote| Some(remote) == preferred.as_ref());
        }
        Ok(found.pop().map(|remote| format!("{remote}/{branch}")))
    }

    pub fn alias(&self, name: &str) -> anyhow::Result<Option<String>> {
        self.setting(&format!("alias.{name}"))
    }

    fn setting(&self, key: &str) -> anyhow::Result<Option<String>> {
        let answer = self
            .git(&["config", "--get", key])
            .bytes_or_none_at_exit_1()?;
        Ok(answer.and_then(|answer| lines_of(&answer).pop()))
    }

    pub fn checked_out(&self) -> anyhow::Result<Option<&str>> {
        if let Some(known) = self.checked_out.get() {
            return Ok(known.as_deref());
        }
        let asked = checked_out_in(&self.folder)?;
        Ok(self.checked_out.get_or_init(|| asked).as_deref())
    }

    pub fn branch(&self) -> anyhow::Result<Option<String>> {
        let head = self.checked_out()?;
        Ok(head.and_then(|head| head.strip_prefix(BRANCHES).map(str::to_owned)))
    }

    pub fn files_changed_between(&self, tip: &str, source: &str) -> anyhow::Result<Vec<PathBuf>> {
        let range = format!("{tip}..{source}");
        let args = [
            "log",
            "--no-show-signature",
            "--format=",
            "--name-only",
            "--no-renames",
            "--no-relative",
            "-m",
            "-z",
            &range,
            "--",
        ];
        Ok(fields(&self.git(&args).bytes()?).map(path_of).collect())
    }

    pub fn tracked(&self, remote: &str, full_name: &str) -> anyhow::Result<Option<Tracked>> {
        let key = format!("remote.{remote}.fetch");
        let fetched = self
            .git(&["config", "--get-all", &key])
            .bytes_or_none_at_exit_1()?
            .unwrap_or_default();
        let fetched = lines_of(&fetched);
        let Some(name) = fetched.iter().find_map(|by| mapped_by(by, full_name)) else {
            return Ok(None);
        };
        Ok(self.commit(&name)?.map(|tip| Tracked {
            short_name: name
                .strip_prefix(REMOTE_BRANCHES)
                .unwrap_or(&name)
                .to_owned(),
            full_name: name,
            tip,
        }))
    }

    pub fn ref_called(&self, revision: &str) -> anyhow::Result<Option<String>> {
        Ok(self
            .lines(&["rev-parse", "--symbolic-full-name", revision])?
            .pop())
    }

    pub fn groups_with(&self, remote: &str) -> anyhow::Result<Vec<String>> {
        let groups = self
            .git(&["config", "--get-regexp", r"^remotes\."])
            .bytes_or_none_at_exit_1()?
            .unwrap_or_default();
        Ok(lines_of(&groups)
            .iter()
            .filter_map(|line| line.strip_prefix("remotes.")?.split_once(' '))
            .filter(|(_, remotes)| remotes.split_whitespace().any(|named| named == remote))
            .map(|(group, _)| group.to_owned())
            .collect())
    }

    pub fn never_had(
        &self,
        tip: &str,
        source: Option<&str>,
        tracked_as: &str,
    ) -> anyhow::Result<Vec<Commit>> {
        let mut had = self.lines(&["for-each-ref", "--format=%(objectname)", BRANCHES])?;
        had.extend(source.map(str::to_owned));
        let not_there_now = self.commits(tip, &had)?;
        if not_there_now.is_empty() || had.is_empty() {
            return Ok(not_there_now);
        }
        had.extend(self.lines(&["log", "-g", "--format=%H", "--branches", "--"])?);
        let tracking = format!("{REMOTE_BRANCHES}{tracked_as}");
        if self.commit(&tracking)?.is_some() {
            let moves = self.lines(&["log", "-g", "--format=%H %gs", &tracking, "--"])?;
            had.extend(
                moves
                    .iter()
                    .filter_map(|line| line.split_once(' '))
                    .filter(|(_, how)| *how == PUSHED_FROM_HERE)
                    .map(|(id, _)| id.to_owned()),
            );
        }
        self.commits(tip, &had)
    }

    pub fn commits(&self, tip: &str, without: &[String]) -> anyhow::Result<Vec<Commit>> {
        let mut revisions = format!("{tip}\n");
        for id in without {
            revisions.push_str(&format!("^{id}\n"));
        }
        self.logged(&revisions, &[])
    }

    pub fn described(&self, ids: &[String]) -> anyhow::Result<Vec<Commit>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.logged(&(ids.join("\n") + "\n"), &["--no-walk=unsorted"])
    }

    fn logged(&self, revisions: &str, how: &[&str]) -> anyhow::Result<Vec<Commit>> {
        let args = [
            "log",
            "--no-show-signature",
            "--ignore-missing",
            IN_FIELDS,
            "--stdin",
        ];
        let args = [&args, how].concat();
        let answer = self.git(&args).told(revisions.as_bytes())?.bytes()?;
        Ok(lines_of(&answer)
            .iter()
            .filter_map(|line| {
                let mut fields = line.splitn(3, BETWEEN_FIELDS).map(str::to_owned);
                Some(Commit {
                    id: fields.next()?,
                    author: fields.next()?,
                    title: fields.next()?,
                })
            })
            .collect())
    }
}

fn lines_of(answer: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(answer)
        .lines()
        .map(str::to_owned)
        .collect()
}

fn without_the_ending(path: &str) -> &str {
    let path = path.trim_matches('/');
    path.strip_suffix(".git").unwrap_or(path)
}

fn mapped_by(refspec: &str, full_name: &str) -> Option<String> {
    let (from, to) = refspec
        .strip_prefix('+')
        .unwrap_or(refspec)
        .split_once(':')?;
    Some(to.replacen('*', matched(from, full_name)?, 1))
}

pub fn matched<'a>(pattern: &str, full_name: &'a str) -> Option<&'a str> {
    match pattern.split_once('*') {
        Some((before, after)) => full_name.strip_prefix(before)?.strip_suffix(after),
        None => (pattern == full_name).then_some(""),
    }
}
