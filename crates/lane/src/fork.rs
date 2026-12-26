use std::path::Path;

use serde::Deserialize;

use crate::DEFAULT_GIT_LIMIT;
use crate::git::{Git, Ran, Tool, ToolError, failed_running};
use crate::pull_request::Gh;
use crate::references::is_repository_name;
use crate::{Error, Repo};

const HEAD_OWNER_FIELD: &str = "headRepositoryOwner";
const NAMES_NO_REPOSITORY: &str = "names no GitHub repository, and a factory that pushes to a fork needs the names of both: point the remote at a GitHub address, such as git@github.com:OWNER/REPO.git or https://github.com/OWNER/REPO";

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Head {
    is_cross_repository: bool,
    #[serde(default)]
    head_repository_owner: Option<HeadOwner>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
struct HeadOwner {
    #[serde(default)]
    login: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UnitHeads {
    InTheProject,
    OnTheFork { login: String },
}

impl Head {
    pub(crate) fn is_from_a_fork(&self) -> bool {
        self.is_cross_repository
    }
}

impl UnitHeads {
    pub(crate) fn fields(&self, fields: &str) -> String {
        match self {
            UnitHeads::InTheProject => fields.to_owned(),
            UnitHeads::OnTheFork { .. } => format!("{fields},{HEAD_OWNER_FIELD}"),
        }
    }

    pub(crate) fn named(&self, branch: &str) -> String {
        match self {
            UnitHeads::InTheProject => branch.to_owned(),
            UnitHeads::OnTheFork { login } => format!("{login}:{branch}"),
        }
    }

    pub(crate) fn hold(&self, head: &Head) -> bool {
        match self {
            UnitHeads::InTheProject => !head.is_cross_repository,
            UnitHeads::OnTheFork { login } => {
                head.is_cross_repository
                    && head
                        .head_repository_owner
                        .as_ref()
                        .is_some_and(|owner| owner.login.eq_ignore_ascii_case(login))
            }
        }
    }
}

impl Repo {
    pub fn pushes_to(&self) -> &str {
        self.fork.as_deref().unwrap_or(&self.remote)
    }

    pub fn fork_can_be_named(&self) -> Result<(), Error> {
        self.unit_heads().map(|_| ())
    }

    pub(crate) fn unit_heads(&self) -> Result<UnitHeads, Error> {
        let Some(fork) = &self.fork else {
            return Ok(UnitHeads::InTheProject);
        };
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        let login = owner_of(&repository_on(&git, &self.root, fork)?);
        let project = repository_on(&git, &self.root, &self.remote)?;
        if owner_of(&project).eq_ignore_ascii_case(&login) {
            return Err(Error::ForkOfItsOwnAccount {
                fork: fork.clone(),
                login,
                project,
            });
        }
        Ok(UnitHeads::OnTheFork { login })
    }
}

impl Gh {
    pub(crate) fn project_named(&self, dir: &Path) -> Result<Option<String>, ToolError> {
        let Some(remote) = &self.project else {
            return Ok(None);
        };
        let repository = repository_on(&Git::limited_to(self.limit), dir, remote)?;
        Ok(Some(format!("{}/{repository}", self.host_of(dir, remote)?)))
    }
}

fn owner_of(repository: &str) -> String {
    let owner = repository.split('/').next().unwrap_or_default();
    owner.to_owned()
}

pub(crate) fn repository_on(git: &Git<'_>, dir: &Path, remote: &str) -> Result<String, ToolError> {
    let as_written = format!("remote.{remote}.url");
    let asks: [&[&str]; 2] = [
        &["config", "--get-all", &as_written],
        &["remote", "get-url", remote],
    ];
    for args in asks {
        let ran = git.ran(dir, args)?;
        let named = ran.stdout.lines().next().and_then(repository_in);
        if let Some(repository) = named.filter(|_| ran.code == Some(0)) {
            return Ok(repository.to_owned());
        }
    }
    let why = Ran {
        code: Some(1),
        stdout: String::new(),
        stderr: format!("the remote {remote} {NAMES_NO_REPOSITORY}"),
    };
    Err(failed_running(Tool::git(), dir, asks[1], &why))
}

fn repository_in(address: &str) -> Option<&str> {
    let path = match address.trim().split_once("://") {
        Some(("file", _)) => return None,
        Some((_, rest)) => rest.split_once('/')?.1,
        None => {
            let (host, path) = address.trim().split_once(':')?;
            (!host.contains('/')).then_some(path)?
        }
    };
    let path = path.trim_matches('/');
    let repository = path.strip_suffix(".git").unwrap_or(path);
    is_repository_name(repository).then_some(repository)
}

#[cfg(test)]
mod tests {
    use super::{Head, HeadOwner, UnitHeads, repository_in};

    #[test]
    fn a_remotes_address_names_its_repository_however_it_is_written() {
        for address in [
            "git@github.com:o/r.git",
            "work-alias:o/r",
            "ssh://git@ssh.github.com:443/o/r.git",
            "https://github.com/o/r/",
            "https://user:made-up-token@git.example.test/o/r.git",
        ] {
            assert_eq!(repository_in(address), Some("o/r"), "{address}");
        }
        for address in [
            "/srv/o/r.git",
            "../r.git",
            "./a:b/r",
            "file:///o/r.git",
            "https://github.com/o",
            "https://github.com/o/r/more",
        ] {
            assert_eq!(repository_in(address), None, "{address}");
        }
    }

    #[test]
    fn a_unit_of_a_fork_has_only_the_heads_that_the_forks_account_owns() {
        let head = |is_cross_repository, login: Option<&str>| Head {
            is_cross_repository,
            head_repository_owner: login.map(|login| HeadOwner {
                login: login.to_owned(),
            }),
        };
        let ours = UnitHeads::OnTheFork {
            login: String::from("Contributor"),
        };
        assert!(ours.hold(&head(true, Some("contributor"))));
        assert!(!ours.hold(&head(true, Some("stranger"))));
        assert!(!ours.hold(&head(true, None)), "a deleted fork has no owner");
        assert!(!ours.hold(&head(false, Some("o"))));
        assert!(UnitHeads::InTheProject.hold(&head(false, None)));
        assert!(!UnitHeads::InTheProject.hold(&head(true, None)));
    }
}
