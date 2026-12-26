use std::collections::BTreeSet;
use std::time::Duration;

use crate::Repo;
use crate::git::{Git, ToolError};

const ASKS_FOR_AT_MOST: Duration = Duration::from_secs(20);
const HEADS: &str = "refs/heads/";
const DEFAULT_BRANCH: &str = "HEAD";
const POINTS_AT: &str = "ref: ";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaseOnRemote {
    Found,
    NoSuchRemote,
    NoBranchesYet,
    NoSuchBranch { default_first: Vec<String> },
    NotTold { why: String },
}

impl BaseOnRemote {
    pub fn of(repo: &Repo) -> BaseOnRemote {
        match asked(repo) {
            Ok(base) => base,
            Err(error) => BaseOnRemote::NotTold {
                why: error.to_string(),
            },
        }
    }
}

fn asked(repo: &Repo) -> Result<BaseOnRemote, ToolError> {
    let Repo {
        root,
        remote,
        branch,
        ..
    } = repo;
    let git = Git::limited_to(ASKS_FOR_AT_MOST);
    let url = git.run(root, &["ls-remote", "--get-url", remote])?;
    if url == *remote {
        return Ok(BaseOnRemote::NoSuchRemote);
    }
    let every_head = format!("{HEADS}*");
    let listed = git.run(
        root,
        &["ls-remote", "--symref", remote, DEFAULT_BRANCH, &every_head],
    )?;
    Ok(among(&listed, branch))
}

fn among(listed: &str, branch: &str) -> BaseOnRemote {
    let mut default = None;
    let mut branches = BTreeSet::new();
    for (value, name) in listed.lines().filter_map(|line| line.split_once('\t')) {
        if let Some(target) = value.strip_prefix(POINTS_AT) {
            if name == DEFAULT_BRANCH {
                default = target.strip_prefix(HEADS);
            }
        } else if let Some(head) = name.strip_prefix(HEADS) {
            branches.insert(head);
        }
    }
    if branches.contains(branch) {
        return BaseOnRemote::Found;
    }
    if branches.is_empty() {
        return BaseOnRemote::NoBranchesYet;
    }
    let default = default.and_then(|default| branches.take(default));
    BaseOnRemote::NoSuchBranch {
        default_first: default
            .into_iter()
            .chain(branches)
            .map(str::to_owned)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{BaseOnRemote, among};
    use crate::Repo;
    use crate::git::{AUTHOR, Git};

    fn git(dir: &Path, args: &[&str]) {
        Git::limited_to(crate::DEFAULT_GIT_LIMIT)
            .run(dir, args)
            .unwrap();
    }

    #[test]
    fn a_remote_without_the_branch_is_told_from_an_empty_one_a_missing_one_and_one_out_of_reach() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        git(
            dir.path(),
            &["init", "-q", "--bare", "-b", "master", "origin.git"],
        );
        git(dir.path(), &["init", "-q", "-b", "main", "repo"]);
        let mut commit = AUTHOR.to_vec();
        commit.extend(["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&root, &commit);
        let base = || BaseOnRemote::of(&Repo::new(&root));

        assert_eq!(base(), BaseOnRemote::NoSuchRemote);
        git(&root, &["remote", "add", "origin", "../origin.git"]);
        assert_eq!(base(), BaseOnRemote::NoBranchesYet);
        git(
            &root,
            &["push", "-q", "origin", "main:master", "main:a/main"],
        );
        assert_eq!(
            base(),
            BaseOnRemote::NoSuchBranch {
                default_first: vec![String::from("master"), String::from("a/main")]
            }
        );
        git(&root, &["push", "-q", "origin", "main"]);
        assert_eq!(base(), BaseOnRemote::Found);
        git(&root, &["remote", "set-url", "origin", "../gone.git"]);
        let unreached = base();
        assert!(
            matches!(&unreached, BaseOnRemote::NotTold { why } if why.contains("gone.git")),
            "{unreached:?}"
        );
    }

    #[test]
    fn a_default_the_remote_does_not_have_is_not_offered() {
        let listed = "ref: refs/heads/gone\tHEAD\nabc\trefs/heads/trunk\nabc\trefs/heads/next";
        assert_eq!(
            among(listed, "main"),
            BaseOnRemote::NoSuchBranch {
                default_first: vec![String::from("next"), String::from("trunk")]
            }
        );
    }
}
