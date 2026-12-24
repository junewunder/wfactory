use std::path::Path;
use std::process::{Command, Output, Stdio};

use wf::anyhow::{self, Context};

use crate::record::{RECORDS_DIR, is_record_path};

pub struct Snapshot<'a> {
    root: &'a Path,
    commit: &'a str,
}

const REGULAR_FILE: &str = "100";
const LINK: &str = "120000";

struct Entry {
    mode: String,
    kind: String,
    object: String,
    path: String,
}

pub struct Change {
    pub commit: String,
    pub parents: Vec<String>,
    pub subject: String,
}

pub enum Place {
    Files,
    OnlyRecords,
    OnlyLinks,
    Nothing,
}

pub fn without_end_slash(path: &str) -> &str {
    path.strip_suffix('/').unwrap_or(path)
}

pub fn stays_inside(path: &str) -> bool {
    without_end_slash(path)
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

    pub fn commit_named(root: &Path, name: &str) -> anyhow::Result<Option<String>> {
        let peeled = format!("{name}^{{commit}}");
        let named = Snapshot { root, commit: name }.git(&[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &peeled,
        ])?;
        match named.status.code() {
            Some(0) => Ok(Some(text(&named).trim().to_owned())),
            Some(1) => Ok(None),
            _ => Err(failed("rev-parse", &named)),
        }
    }

    pub fn commit(&self) -> &'a str {
        self.commit
    }

    pub fn follows(&self, earlier: &str) -> anyhow::Result<bool> {
        let asked = self.git(&["merge-base", "--is-ancestor", earlier, self.commit])?;
        match asked.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(failed("merge-base", &asked)),
        }
    }

    pub fn changes_since(&self, earlier: &str, path: &str) -> anyhow::Result<Vec<Change>> {
        let range = format!("{earlier}..{}", self.commit);
        let logged = self.git(&[
            "log",
            "--no-show-signature",
            "--format=%H%x00%P%x00%s",
            &range,
            "--",
            without_end_slash(path),
        ])?;
        if !logged.status.success() {
            return Err(failed("log", &logged));
        }
        text(&logged).lines().map(change).collect()
    }

    fn git(&self, args: &[&str]) -> anyhow::Result<Output> {
        let mut literal = vec!["--literal-pathspecs"];
        literal.extend(args);
        self.git_with_pathspecs(&literal)
    }

    fn git_with_pathspecs(&self, args: &[&str]) -> anyhow::Result<Output> {
        Command::new("git")
            .args(["-c", "core.quotePath=false"])
            .args(args)
            .current_dir(self.root)
            .stdin(Stdio::null())
            .output()
            .context("cannot run git: install it")
    }

    fn listed(&self, options: &[&str], within: &[&str]) -> anyhow::Result<Vec<Entry>> {
        let mut args = vec!["ls-tree", "-z", "--full-tree"];
        args.extend(options);
        args.extend([self.commit, "--"]);
        args.extend(within);
        let listed = self.git(&args)?;
        if !listed.status.success() {
            return Err(failed("ls-tree", &listed));
        }
        text(&listed).split_terminator('\0').map(entry).collect()
    }

    pub fn place(&self, path: &str) -> anyhow::Result<Place> {
        let entries = self.listed(&["-r"], &[path])?;
        let holds = |mode: &str| entries.iter().any(|entry| entry.mode.starts_with(mode));
        let searched = entries
            .iter()
            .any(|entry| entry.mode.starts_with(REGULAR_FILE) && !is_record_path(&entry.path));
        Ok(if searched {
            Place::Files
        } else if holds(REGULAR_FILE) {
            Place::OnlyRecords
        } else if holds(LINK) {
            Place::OnlyLinks
        } else {
            Place::Nothing
        })
    }

    pub fn file(&self, path: &str) -> anyhow::Result<Option<String>> {
        let entries = self.listed(&[], &[without_end_slash(path)])?;
        let Some(entry) = entries.iter().find(|entry| entry.kind == "blob") else {
            return Ok(None);
        };
        let shown = self.git(&["cat-file", "blob", &entry.object])?;
        if !shown.status.success() {
            return Err(failed("cat-file", &shown));
        }
        Ok(Some(text(&shown)))
    }

    pub fn paths(&self, within: &[&str]) -> anyhow::Result<Vec<String>> {
        let entries = self.listed(&["-r"], within)?;
        Ok(entries
            .into_iter()
            .map(|entry| entry.path)
            .filter(|path| !is_record_path(path))
            .collect())
    }

    pub fn records(&self) -> anyhow::Result<Vec<String>> {
        let entries = self.listed(&["-r"], &[RECORDS_DIR])?;
        Ok(entries
            .into_iter()
            .filter(|entry| entry.mode.starts_with(REGULAR_FILE) && is_record_path(&entry.path))
            .map(|entry| entry.path)
            .collect())
    }

    pub fn lines_with(
        &self,
        wanted: &str,
        whole_words: bool,
        within: &[&str],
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
        let within: Vec<String> = within
            .iter()
            .map(|path| format!(":(top,literal){path}"))
            .chain([format!(":(top,exclude,glob){RECORDS_DIR}/*.toml")])
            .collect();
        args.extend(within.iter().map(String::as_str));
        let found = self.git_with_pathspecs(&args)?;
        match found.status.code() {
            Some(0) if found.stderr.is_empty() => Ok(text(&found)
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

fn entry(listed: &str) -> anyhow::Result<Entry> {
    let read = || {
        let (described, path) = listed.split_once('\t')?;
        let [mode, kind, object] = described.split(' ').collect::<Vec<_>>()[..] else {
            return None;
        };
        Some(Entry {
            mode: mode.to_owned(),
            kind: kind.to_owned(),
            object: object.to_owned(),
            path: path.to_owned(),
        })
    };
    read().with_context(|| {
        format!("git ls-tree said {listed:?}, which is not a mode, a kind, an object and a path")
    })
}

fn change(logged: &str) -> anyhow::Result<Change> {
    let [commit, parents, subject] = logged.splitn(3, '\0').collect::<Vec<_>>()[..] else {
        anyhow::bail!(
            "git log said {logged:?}, which is not a commit, its parents and its subject"
        );
    };
    Ok(Change {
        commit: commit.to_owned(),
        parents: parents.split_whitespace().map(str::to_owned).collect(),
        subject: subject.to_owned(),
    })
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
