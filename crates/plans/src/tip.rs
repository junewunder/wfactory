use std::path::Path;

use lane::{DEFAULT_GIT_LIMIT, Git};

const SHOWN_OF_A_COMMIT: usize = 12;

pub struct Tip {
    pub commit: String,
    pub words: String,
    first_parents: Vec<String>,
}

pub fn short(commit: &str) -> &str {
    commit.get(..SHOWN_OF_A_COMMIT).unwrap_or(commit)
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
            let line = git.run(root, &["rev-list", "--first-parent", &commit])?;
            return Ok(Tip {
                words: format!("{branch} at {} ({words})", short(&commit)),
                first_parents: line.lines().map(str::to_owned).collect(),
                commit,
            });
        }
        anyhow::bail!(
            "this clone does not have the branch {branch}: get it with git fetch {remote} {branch}"
        )
    }

    pub fn back(&self, commits: usize) -> Option<&str> {
        self.first_parents.get(commits).map(String::as_str)
    }

    pub fn commits_back_to(&self, commit: &str) -> Option<usize> {
        self.first_parents.iter().position(|one| one == commit)
    }

    pub fn holds(&self, root: &Path, path: &str) -> anyhow::Result<bool> {
        let found = Git::limited_to(DEFAULT_GIT_LIMIT)
            .run(root, &["ls-tree", "--full-tree", &self.commit, "--", path])?;
        Ok(!found.is_empty())
    }
}
