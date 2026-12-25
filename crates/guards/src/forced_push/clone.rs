use std::path::Path;

use crate::git::Git;

pub const BRANCHES: &str = "refs/heads/";
pub const REMOTE_BRANCHES: &str = "refs/remotes/";
const HEAD: &str = "HEAD";
pub const USUAL_DEFAULTS: [&str; 2] = ["main", "master"];
const PUSHED_FROM_HERE: &str = "update by push";
const IN_FIELDS: &str = "--format=%h%x1f%an%x1f%s";
const BETWEEN_FIELDS: char = '\u{1f}';
const NO_PROTOCOL: &str = "none";
const NO_LAZY_FETCH_ENV: &str = "GIT_NO_LAZY_FETCH";

pub struct CloneHere<'a> {
    pub folder: &'a Path,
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

impl CloneHere<'_> {
    pub fn git(&self, args: &[&str]) -> Git<'_> {
        Git::new(self.folder, args)
            .env(lane::GIT_PROTOCOLS_ENV, NO_PROTOCOL)
            .env(NO_LAZY_FETCH_ENV, "1")
    }

    pub fn lines(&self, args: &[&str]) -> anyhow::Result<Vec<String>> {
        Ok(lines_of(&self.git(args).bytes()?))
    }

    pub fn commit(&self, revision: &str) -> anyhow::Result<Option<String>> {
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
        let own = format!("{REMOTE_BRANCHES}{remote}/{HEAD}");
        let every = format!("{REMOTE_BRANCHES}*/{HEAD}");
        let heads = self.lines(&[
            "for-each-ref",
            "--format=%(refname) %(symref)",
            &own,
            &every,
        ])?;
        let told: Vec<(&str, &str)> = heads
            .iter()
            .filter_map(|line| {
                let (head, to) = line.split_once(' ')?;
                Some((head, to.strip_prefix(head.strip_suffix(HEAD)?)?))
            })
            .collect();
        if let Some((_, branch)) = told.iter().find(|(head, _)| *head == own) {
            return Ok(vec![(*branch).to_owned()]);
        }
        Ok(told
            .into_iter()
            .map(|(_, branch)| branch)
            .chain(USUAL_DEFAULTS)
            .map(str::to_owned)
            .collect())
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
