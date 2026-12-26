use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Context;
use lane::{DEFAULT_GIT_LIMIT, Git};
use serde::Serialize;
use wf::Timestamp;

use crate::text::one_line;

const GIT: Git<'static> = Git::limited_to(DEFAULT_GIT_LIMIT);
const COMMIT_BEGINS: char = '\u{1}';
const SHORT_COMMIT: usize = 9;
const MOST_COMMITS_SHOWN: usize = 15;
const MOST_FILES_SHOWN: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Landed {
    pub commit: String,
    pub at: Timestamp,
    pub subject: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BaseSince {
    pub base: String,
    pub files: usize,
    pub last_commit_at: Timestamp,
    pub landed: Vec<Landed>,
    pub older_the_branch_lacks: usize,
}

fn fetched(root: &Path, args: &[&str]) -> anyhow::Result<()> {
    let fetch = [
        "fetch",
        "-q",
        "--no-tags",
        "--no-recurse-submodules",
        "--no-write-fetch-head",
    ];
    GIT.run(root, &[&fetch, args].concat())?;
    Ok(())
}

fn landed(raw: &str) -> Vec<Landed> {
    let mut landed: Vec<Landed> = Vec::new();
    for field in raw.split('\0').map(|field| field.trim_start_matches('\n')) {
        if let Some(header) = field.strip_prefix(COMMIT_BEGINS) {
            let mut fields = header.splitn(3, ' ');
            let commit = fields.next().unwrap_or_default().to_owned();
            let at = fields.next().and_then(|at| at.parse().ok());
            landed.push(Landed {
                commit,
                at: at
                    .and_then(|at| Timestamp::from_second(at).ok())
                    .unwrap_or_default(),
                subject: fields.next().unwrap_or_default().to_owned(),
                files: Vec::new(),
            });
        } else if let Some(last) = landed.last_mut().filter(|_| !field.is_empty()) {
            last.files.push(field.to_owned());
        }
    }
    landed
}

impl BaseSince {
    pub fn read(
        root: &Path,
        remote: &str,
        base: &str,
        number: u64,
        head: &str,
    ) -> anyhow::Result<BaseSince> {
        let tracking = format!("refs/remotes/{remote}/{base}");
        fetched(root, &[remote, &format!("+refs/heads/{base}:{tracking}")])?;
        let there = format!("{head}^{{commit}}");
        if GIT.run(root, &["cat-file", "-e", &there]).is_err() {
            fetched(root, &[remote, &format!("refs/pull/{number}/head")])?;
        }
        let parted = GIT
            .run(root, &["merge-base", &tracking, head])
            .with_context(|| {
                format!(
                    "this clone holds no commit that the pull request and {remote}/{base} share"
                )
            })?;
        let own = GIT.run(
            root,
            &[
                "diff-tree",
                "-r",
                "-z",
                "--name-only",
                "--no-renames",
                &parted,
                head,
            ],
        )?;
        let own: BTreeSet<&str> = own.split('\0').filter(|file| !file.is_empty()).collect();
        let last = GIT.run(
            root,
            &["log", "-1", "--no-show-signature", "--format=%ct", head],
        )?;
        let last_commit_at = Timestamp::from_second(last.parse()?)?;
        let format = format!("--format={COMMIT_BEGINS}%H %ct %s");
        let raw = GIT.run(
            root,
            &[
                "log",
                "--no-show-signature",
                "--first-parent",
                "--diff-merges=first-parent",
                "--no-renames",
                "--name-only",
                "-z",
                &format,
                &tracking,
                "--not",
                head,
                "--",
            ],
        )?;
        let mut touching = landed(&raw);
        for one in &mut touching {
            one.files.retain(|file| own.contains(file.as_str()));
        }
        touching.retain(|one| !one.files.is_empty());
        let (landed, older): (Vec<Landed>, Vec<Landed>) = touching
            .into_iter()
            .partition(|one| one.at >= last_commit_at);
        Ok(BaseSince {
            base: format!("{remote}/{base}"),
            files: own.len(),
            last_commit_at,
            landed,
            older_the_branch_lacks: older.len(),
        })
    }

    pub fn human(&self, ago: impl Fn(Timestamp) -> String) -> String {
        let base = &self.base;
        let since = format!(
            "in the {} it changes, since its last commit ({})",
            match self.files {
                1 => String::from("1 file"),
                many => format!("{many} files"),
            },
            ago(self.last_commit_at)
        );
        let mut lines = vec![match self.landed.len() {
            0 => format!("Nothing changed on {base} {since}."),
            _ => format!("Changed on {base} {since}, newest first:"),
        }];
        lines.extend(self.landed.iter().take(MOST_COMMITS_SHOWN).map(|one| {
            let mut files: Vec<String> = one
                .files
                .iter()
                .take(MOST_FILES_SHOWN)
                .map(|file| one_line(file))
                .collect();
            if one.files.len() > files.len() {
                files.push(format!("{} more", one.files.len() - files.len()));
            }
            format!(
                "- {} {}, {}: {}",
                one.commit.get(..SHORT_COMMIT).unwrap_or(&one.commit),
                one_line(&one.subject),
                ago(one.at),
                files.join(", ")
            )
        }));
        if let Some(more @ 1..) = self.landed.len().checked_sub(MOST_COMMITS_SHOWN) {
            lines.push(format!("- and {more} older ones"));
        }
        if self.older_the_branch_lacks > 0 {
            lines.push(format!(
                "Commits on {base} from before that, in the same files, that its branch lacks too: {}.",
                self.older_the_branch_lacks
            ));
        }
        lines.join("\n")
    }
}
