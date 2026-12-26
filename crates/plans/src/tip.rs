use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use lane::{DEFAULT_GIT_LIMIT, Git};

const SHOWN_OF_A_COMMIT: usize = 12;

pub struct Tip {
    pub commit: String,
    pub words: String,
    first_parents: Vec<Landed>,
}

struct Landed {
    commit: String,
    at: Timestamp,
}

pub fn short(commit: &str) -> &str {
    commit.get(..SHOWN_OF_A_COMMIT).unwrap_or(commit)
}

fn landed(line: &str) -> anyhow::Result<Landed> {
    let (commit, seconds) = line
        .split_once(' ')
        .with_context(|| format!("git rev-list gave no date in {line:?}"))?;
    Ok(Landed {
        commit: commit.to_owned(),
        at: Timestamp::from_second(seconds.parse()?)?,
    })
}

impl Tip {
    pub fn of(repo: &lane::Repo) -> anyhow::Result<Tip> {
        let lane::Repo {
            root,
            remote,
            branch,
            ..
        } = repo;
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let places = [
            (
                format!("refs/remotes/{remote}/{branch}"),
                format!("as last fetched; git fetch {remote} {branch} gets a newer one"),
            ),
            (
                format!("refs/heads/{branch}"),
                format!("the local branch, since nothing was fetched from {remote}"),
            ),
        ];
        for (place, words) in places {
            let named = format!("{place}^{{commit}}");
            let ran = git.ran(root, &["rev-parse", "--verify", "--quiet", &named])?;
            if ran.code != Some(0) {
                continue;
            }
            let commit = ran.stdout.trim().to_owned();
            let line = git.run(
                root,
                &[
                    "rev-list",
                    "--first-parent",
                    "--no-commit-header",
                    "--format=%H %ct",
                    &commit,
                ],
            )?;
            return Ok(Tip {
                words: format!("{branch} at {} ({words})", short(&commit)),
                first_parents: line.lines().map(landed).collect::<anyhow::Result<_>>()?,
                commit,
            });
        }
        anyhow::bail!(
            "this clone does not have the branch {branch}: get it with git fetch {remote} {branch}"
        )
    }

    pub fn back(&self, commits: usize) -> Option<&str> {
        self.first_parents
            .get(commits)
            .map(|landed| landed.commit.as_str())
    }

    pub fn date_of(&self, commits_back: usize) -> anyhow::Result<Timestamp> {
        self.first_parents
            .get(commits_back)
            .map(|landed| landed.at)
            .with_context(|| format!("no commit is {commits_back} before {}", self.commit))
    }

    pub fn commits_back_to(&self, commit: &str) -> Option<usize> {
        self.first_parents
            .iter()
            .position(|landed| landed.commit == commit)
    }

    pub fn holds(&self, root: &Path, path: &str) -> anyhow::Result<bool> {
        let found = Git::limited_to(DEFAULT_GIT_LIMIT)
            .run(root, &["ls-tree", "--full-tree", &self.commit, "--", path])?;
        Ok(!found.is_empty())
    }
}
