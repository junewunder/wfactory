use std::path::{Path, PathBuf};

use crate::git::what_git_would_do;
use wf::report::shell::RanIn;
use wf::report::shell::git::{Act, Does};

use crate::git_words::subcommand;
use crate::sent_out::{Repository, repository_of};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoesTo {
    pub folder: PathBuf,
    pub remote: Option<String>,
    pub repositories: Vec<Option<String>>,
}

impl GoesTo {
    pub fn somewhere(folder: PathBuf) -> GoesTo {
        GoesTo {
            folder,
            remote: None,
            repositories: Vec::new(),
        }
    }

    pub fn of(found: &RanIn, folder: &Path) -> anyhow::Result<GoesTo> {
        let here = GoesTo::somewhere(folder.to_owned());
        if found.ran.program == "gh" {
            let repositories = match repository_of(found) {
                Repository::Named(named) => vec![Some(named)],
                Repository::NotOnGithub => vec![None],
                Repository::OfTheFolder => lane::github_repositories(folder, None),
            };
            return Ok(GoesTo {
                repositories,
                ..here
            });
        }
        let Some(call) = what_git_would_do(&found.ran, folder)? else {
            return Ok(here);
        };
        let Some(checkout) = call.checkout else {
            return Ok(here);
        };
        let folder = checkout.work_tree.unwrap_or(checkout.git_dir);
        let is_a_push = subcommand(&found.ran.args).is_some_and(|(name, _)| name == "push");
        let remote = match call.does {
            Does::Acts(acts) => acts.into_iter().find_map(|act| match act {
                Act::Pushes(push) => Some(push.remote),
                _ => None,
            }),
            _ if is_a_push => subcommand(&found.ran.args)
                .and_then(|(_, args)| args.iter().find(|arg| !arg.starts_with('-')))
                .cloned(),
            _ => None,
        };
        Ok(GoesTo {
            repositories: lane::github_repositories(&folder, remote.as_deref()),
            folder,
            remote,
        })
    }
}
