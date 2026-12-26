use std::path::Path;

use crate::DEFAULT_GIT_LIMIT;
use crate::git::Git;
use crate::kept_out::git_unlogged;
use crate::references::is_repository_name;

const PREFIXES: [&str; 3] = [
    "git@github.com:",
    "https://github.com/",
    "ssh://git@github.com/",
];
const WHAT_TO_SET: &str = "Set origin to this checkout's GitHub SSH or HTTPS URL, such as git@github.com:OWNER/REPO.git or https://github.com/OWNER/REPO";

pub fn github_repository(checkout: &Path) -> Result<String, String> {
    let origin = Git::limited_to(DEFAULT_GIT_LIMIT)
        .run(checkout, &["remote", "get-url", "origin"])
        .map_err(|error| format!("{error}. {WHAT_TO_SET}"))?;
    named_by(&origin).map(str::to_owned).ok_or_else(|| {
        format!(
            "origin of {} names no GitHub repository. {WHAT_TO_SET}",
            checkout.display()
        )
    })
}

pub fn github_repositories(checkout: &Path, remote: Option<&str>) -> Vec<Option<String>> {
    let answer = |args: &[&str]| {
        let ran = git_unlogged(checkout, args).ok()?;
        (ran.code == Some(0)).then_some(ran.stdout)
    };
    let remotes = match remote {
        Some(remote) => remote.to_owned(),
        None => answer(&["remote"]).unwrap_or_default(),
    };
    let mut found = Vec::new();
    for remote in remotes.lines() {
        for args in [
            &["remote", "get-url", "--all", remote][..],
            &["remote", "get-url", "--push", "--all", remote],
        ] {
            let addresses = answer(args).unwrap_or_else(|| remote.to_owned());
            for address in addresses.lines() {
                let repository = named_by(address).map(str::to_owned);
                if !found.contains(&repository) {
                    found.push(repository);
                }
            }
        }
    }
    found
}

fn named_by(origin: &str) -> Option<&str> {
    let path = PREFIXES
        .into_iter()
        .find_map(|prefix| origin.trim().strip_prefix(prefix))?
        .trim_end_matches('/');
    let repository = path.strip_suffix(".git").unwrap_or(path);
    is_repository_name(repository).then_some(repository)
}
