use std::path::Path;
use std::process::{Command, Output, Stdio};

use wf::anyhow::{self, Context, bail};

pub struct Snapshot<'a> {
    root: &'a Path,
    commit: &'a str,
}

struct Entry {
    kind: String,
    object: String,
}

pub fn stays_inside(path: &str) -> bool {
    path.strip_suffix('/')
        .unwrap_or(path)
        .split('/')
        .all(|part| !matches!(part, "" | "." | ".."))
}

fn is_whole_id(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64)
        && commit
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

impl<'a> Snapshot<'a> {
    pub fn at(root: &'a Path, commit: &'a str) -> anyhow::Result<Option<Snapshot<'a>>> {
        if !is_whole_id(commit) {
            return Ok(None);
        }
        let snapshot = Snapshot { root, commit };
        let peeled = format!("{commit}^{{commit}}");
        let named = snapshot.git(&["rev-parse", "--verify", "--quiet", &peeled])?;
        Ok(match named.status.code() {
            Some(0) => (text(&named).trim() == commit).then_some(snapshot),
            Some(1) => None,
            _ => return Err(failed("rev-parse", &named)),
        })
    }

    fn git(&self, args: &[&str]) -> anyhow::Result<Output> {
        Command::new("git")
            .args(["--literal-pathspecs", "-c", "core.quotePath=false"])
            .args(args)
            .current_dir(self.root)
            .stdin(Stdio::null())
            .output()
            .context("cannot run git: install it")
    }

    fn entry(&self, path: &str) -> anyhow::Result<Option<Entry>> {
        let path = path.strip_suffix('/').unwrap_or(path);
        let listed = self.git(&["ls-tree", "-z", "--full-tree", self.commit, "--", path])?;
        if !listed.status.success() {
            return Err(failed("ls-tree", &listed));
        }
        let listed = text(&listed);
        let Some((described, _)) = listed.split_once('\t') else {
            return Ok(None);
        };
        let [_, kind, object] = described.split(' ').collect::<Vec<_>>()[..] else {
            bail!("git ls-tree said {described:?}, which is not a mode, a kind and an object");
        };
        Ok(Some(Entry {
            kind: kind.to_owned(),
            object: object.to_owned(),
        }))
    }

    pub fn can_search_in(&self, path: &str) -> anyhow::Result<bool> {
        Ok(self
            .entry(path)?
            .is_some_and(|entry| matches!(entry.kind.as_str(), "blob" | "tree")))
    }

    pub fn file(&self, path: &str) -> anyhow::Result<Option<String>> {
        let Some(entry) = self.entry(path)?.filter(|entry| entry.kind == "blob") else {
            return Ok(None);
        };
        let shown = self.git(&["cat-file", "blob", &entry.object])?;
        if !shown.status.success() {
            return Err(failed("cat-file", &shown));
        }
        Ok(Some(text(&shown)))
    }

    pub fn paths(&self, within: &[String]) -> anyhow::Result<Vec<String>> {
        let mut args = vec!["ls-tree", "-r", "-z", "--name-only", "--full-tree"];
        args.extend([self.commit, "--"]);
        args.extend(within.iter().map(String::as_str));
        let listed = self.git(&args)?;
        if !listed.status.success() {
            return Err(failed("ls-tree", &listed));
        }
        Ok(text(&listed)
            .split_terminator('\0')
            .map(String::from)
            .collect())
    }

    pub fn lines_with(
        &self,
        wanted: &str,
        whole_words: bool,
        within: &[String],
    ) -> anyhow::Result<Vec<String>> {
        let mut args = vec![
            "grep",
            "--fixed-strings",
            "--line-number",
            "--full-name",
            "--no-color",
            "--no-column",
            "--no-textconv",
            "--no-recurse-submodules",
        ];
        args.extend(whole_words.then_some("--word-regexp"));
        args.extend(["-e", wanted, self.commit, "--"]);
        args.extend(within.iter().map(String::as_str));
        let found = self.git(&args)?;
        match found.status.code() {
            Some(0) => Ok(text(&found)
                .lines()
                .map(|line| self.without_commit(line))
                .collect()),
            Some(1) if found.stderr.is_empty() => Ok(Vec::new()),
            _ => Err(failed("grep", &found)),
        }
    }

    fn without_commit(&self, line: &str) -> String {
        line.replacen(&format!("{}:", self.commit), "", 1)
    }
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn failed(asked: &str, output: &Output) -> anyhow::Error {
    anyhow::anyhow!(
        "git {asked} ended with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    )
}
