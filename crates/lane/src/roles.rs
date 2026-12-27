use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::github::{hold_github, write_github};
use crate::words::{BOT_SUFFIX, GITHUBS_NAME_FOR_A_DELETED_ACCOUNT};
use crate::{Error, Gh, ToolError};

pub const ROLES_KEPT: SignedDuration = SignedDuration::from_mins(5);
const FORBIDDEN: &str = "HTTP 403";
const NOT_FOUND: &str = "HTTP 404";
const GITHUBS_WORDS_SHOWN_BY_GH: &str = "gh: ";
const ANY_STATUS: &str = "(HTTP ";
const GITHUBS_OWN_FAULT: &str = "Something went wrong while executing your query";
const NO_ROLE: &str = "none";
const BASE_ROLES_THAT_PUSH: [&str; 2] = ["admin", "write"];
pub(crate) const VIEWER_PERMISSIONS_THAT_PUSH: [&str; 3] = ["ADMIN", "MAINTAIN", "WRITE"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum May {
    ApproveAndMerge,
    Approve,
    OnlySuggest,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccountRole {
    pub login: String,
    pub may: May,
    pub why: String,
}

impl AccountRole {
    pub fn may_approve(&self) -> bool {
        matches!(self.may, May::ApproveAndMerge | May::Approve)
    }

    pub fn may_merge(&self) -> bool {
        self.may == May::ApproveAndMerge
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Found {
    Role { name: String, can_push: bool },
    App,
    Gone,
    Unknown { why: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Kept {
    at: Timestamp,
    found: Found,
}

type Known = BTreeMap<String, Kept>;

pub(crate) const OWN_PERMISSION_HERE: &str = "query=query OwnPermission($owner:String!,$name:String!){viewer{login __typename} repository(owner:$owner,name:$name){viewerPermission}}";

#[derive(Deserialize)]
struct Permission {
    permission: String,
    role_name: String,
    user: Option<Collaborator>,
}

#[derive(Deserialize)]
struct Collaborator {
    permissions: Booleans,
}

#[derive(Deserialize)]
struct Booleans {
    push: bool,
}

#[derive(Deserialize)]
struct Profile {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct Graph {
    data: OwnPermission,
}

#[derive(Deserialize)]
struct OwnPermission {
    viewer: Viewer,
    repository: Option<OwnRole>,
}

impl OwnPermission {
    fn role(&self) -> Option<Found> {
        let permission = self.repository.as_ref()?.viewer_permission.as_deref()?;
        let can_push = VIEWER_PERMISSIONS_THAT_PUSH.contains(&permission);
        if self.viewer.login.is_empty() || !(can_push || matches!(permission, "READ" | "TRIAGE")) {
            return None;
        }
        Some(Found::Role {
            can_push,
            name: permission.to_ascii_lowercase(),
        })
    }
}

#[derive(Deserialize)]
struct Viewer {
    login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnRole {
    viewer_permission: Option<String>,
}

pub struct Roles<'a> {
    gh: Gh,
    dir: &'a Path,
    repo: &'a str,
    apps_that_approve: &'a [&'a str],
    file: Option<PathBuf>,
}

impl<'a> Roles<'a> {
    pub fn new(gh: &Gh, dir: &'a Path, repo: &'a str) -> Roles<'a> {
        let file = gh.backoff.file().map(|file| {
            let mut key = Sha256::new();
            key.update(gh.program.as_os_str().as_encoded_bytes());
            key.update([0]);
            key.update(repo.to_ascii_lowercase());
            file.with_added_extension(format!("roles-{:x}.json", key.finalize()))
        });
        Roles {
            gh: gh.impatient(),
            dir,
            repo,
            apps_that_approve: &[],
            file,
        }
    }

    pub fn with_apps_that_approve(self, apps: &'a [&'a str]) -> Roles<'a> {
        Roles {
            apps_that_approve: apps,
            ..self
        }
    }

    pub fn of(&self, login: &str) -> Result<AccountRole, Error> {
        self.answer(login, ROLES_KEPT)
    }

    pub fn of_now(&self, login: &str) -> Result<AccountRole, Error> {
        self.answer(login, SignedDuration::ZERO)
    }

    fn answer(&self, login: &str, kept: SignedDuration) -> Result<AccountRole, Error> {
        let name = login.trim().to_ascii_lowercase();
        let found = if name.is_empty() || name == GITHUBS_NAME_FOR_A_DELETED_ACCOUNT {
            Found::Gone
        } else if name.ends_with(BOT_SUFFIX) {
            Found::App
        } else if !can_be_a_login(&name) {
            Found::Unknown {
                why: String::from("GitHub has no account names like it"),
            }
        } else {
            self.shared(&name, kept)?
        };
        let (may, why) = self.judged(login.trim(), &found);
        Ok(AccountRole {
            login: login.trim().to_owned(),
            may,
            why,
        })
    }

    fn judged(&self, login: &str, found: &Found) -> (May, String) {
        let repo = self.repo;
        match found {
            Found::Role {
                name,
                can_push: true,
            } => (
                May::ApproveAndMerge,
                format!("{login} has the role {name} in {repo}, which can push"),
            ),
            Found::Role { name, .. } if name == NO_ROLE => {
                (May::OnlySuggest, format!("{login} has no role in {repo}"))
            }
            Found::Role { name, .. } => (
                May::OnlySuggest,
                format!("{login} has the role {name} in {repo}, which cannot push"),
            ),
            Found::App if self.names_the_app(login) => (
                May::Approve,
                format!("{login} is an app the factory names as one that approves work"),
            ),
            Found::App => (
                May::OnlySuggest,
                format!("{login} is an app the factory does not name as one that approves work"),
            ),
            Found::Gone if login.is_empty() => (
                May::OnlySuggest,
                String::from("GitHub names no account, as it does once an account is deleted"),
            ),
            Found::Gone => (
                May::OnlySuggest,
                format!("{login} is no account on GitHub, or a deleted one"),
            ),
            Found::Unknown { why } => (
                May::Unknown,
                format!("wf cannot tell what {login} may do in {repo}: {why}"),
            ),
        }
    }

    fn names_the_app(&self, login: &str) -> bool {
        let bare = |name: &str| {
            let name = name.trim().to_ascii_lowercase();
            name.strip_suffix(BOT_SUFFIX)
                .map(str::to_owned)
                .unwrap_or(name)
        };
        self.apps_that_approve
            .iter()
            .any(|app| bare(app) == bare(login))
    }

    fn known(&self, file: &Path, kept: SignedDuration) -> Known {
        let read = std::fs::read(file).ok();
        let mut known: Known = read
            .and_then(|read| serde_json::from_slice(&read).ok())
            .unwrap_or_default();
        let now = self.gh.clock.now();
        known.retain(|_, role| (SignedDuration::ZERO..kept).contains(&now.duration_since(role.at)));
        known
    }

    fn shared(&self, login: &str, kept: SignedDuration) -> Result<Found, Error> {
        let Some(file) = &self.file else {
            return self.ask(login);
        };
        let not_shared = |error: std::io::Error| {
            tracing::warn!(name: "roles.not_shared", path = %file.display(), why = %error, "roles.not_shared");
        };
        let reused = || {
            let found = self.known(file, kept).remove(login)?.found;
            tracing::debug!(name: "roles.reused", repo = self.repo, login, "roles.reused");
            Some(found)
        };
        if let Some(found) = reused() {
            return Ok(found);
        }
        let _turn = match hold_github(file) {
            Ok(turn) => turn,
            Err(error) => {
                not_shared(error);
                return self.ask(login);
            }
        };
        if let Some(found) = reused() {
            return Ok(found);
        }
        let at = self.gh.clock.now();
        let found = self.ask(login)?;
        let mut known = self.known(file, ROLES_KEPT);
        let role = Kept {
            at,
            found: found.clone(),
        };
        known.insert(login.to_owned(), role);
        if let Err(error) = write_github(file, &known) {
            not_shared(error);
        }
        Ok(found)
    }

    fn ask(&self, login: &str) -> Result<Found, Error> {
        let path = format!("repos/{}/collaborators/{login}/permission", self.repo);
        let found = match self.gh.run(self.dir, &["api", &path]) {
            Ok(said) => {
                let said: Permission = self.parsed(&path, &said)?;
                let can_push = match said.user {
                    Some(user) => user.permissions.push,
                    None => BASE_ROLES_THAT_PUSH.contains(&said.permission.as_str()),
                };
                Found::Role {
                    name: said.role_name,
                    can_push,
                }
            }
            Err(error) if refused_with(&error, FORBIDDEN) => self.own_role(login)?,
            Err(error) if refused_with(&error, NOT_FOUND) => self.who_is(login)?,
            Err(error) => return Err(error.into()),
        };
        tracing::info!(name: "roles.asked", repo = self.repo, login, found = ?found, "roles.asked");
        Ok(found)
    }

    fn own_role(&self, login: &str) -> Result<Found, Error> {
        let unknown = || Found::Unknown {
            why: String::from(
                "GitHub shows other accounts' permissions only to an account that can push there, and the one gh is signed in as was refused",
            ),
        };
        let own = match self.viewer(&[]) {
            Err(Error::Tool(error)) if refuses_the_query(&error) => return Ok(unknown()),
            own => own?,
        };
        if !own.viewer.login.eq_ignore_ascii_case(login) {
            return Ok(unknown());
        }
        Ok(own.role().unwrap_or_else(unknown))
    }

    fn viewer(&self, env: &[(&str, &str)]) -> Result<OwnPermission, Error> {
        let (owner, name) = self.repo.split_once('/').unwrap_or((self.repo, ""));
        let owner = format!("owner={owner}");
        let name = format!("name={name}");
        let args = [
            "api",
            "graphql",
            "-f",
            OWN_PERMISSION_HERE,
            "-f",
            &owner,
            "-f",
            &name,
        ];
        let said = self.gh.run_with_env(self.dir, &args, env)?;
        Ok(self
            .parsed::<Graph>("api graphql OwnPermission", &said)?
            .data)
    }

    pub fn signed_in(
        &self,
        lanes_env: Option<&BTreeMap<String, String>>,
    ) -> Result<AccountRole, Error> {
        let mut env = Vec::new();
        if let Some(lanes_env) = lanes_env {
            for name in crate::SIGN_IN_ENV {
                env.push((name, lanes_env.get(name).map_or("", String::as_str)));
            }
        }
        Ok(self.account_role(self.viewer(&env)?))
    }

    fn account_role(&self, own: OwnPermission) -> AccountRole {
        let found = own.role().unwrap_or_else(|| Found::Unknown {
            why: String::from("GitHub did not give a known permission for the signed-in account"),
        });
        let login = own.viewer.login;
        let (may, why) = self.judged(&login, &found);
        AccountRole { login, may, why }
    }

    fn who_is(&self, login: &str) -> Result<Found, Error> {
        let path = format!("users/{login}");
        let said = match self.gh.run(self.dir, &["api", &path]) {
            Err(error) if refused_with(&error, NOT_FOUND) => return Ok(Found::Gone),
            said => said?,
        };
        let profile: Profile = self.parsed(&path, &said)?;
        Ok(match profile.kind.as_str() {
            "Bot" => Found::App,
            _ => Found::Unknown {
                why: String::from(
                    "the account exists, and GitHub finds no such repository for the account gh is signed in as",
                ),
            },
        })
    }

    fn parsed<T: DeserializeOwned>(&self, asked: &str, said: &str) -> Result<T, Error> {
        serde_json::from_str(said).map_err(|error| Error::GhAnswer {
            asked: asked.to_owned(),
            answer: self.gh.answer_in_an_error(said),
            why: error.to_string(),
        })
    }
}

pub(crate) fn can_be_a_login(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

impl Gh {
    fn viewer_here(&self, dir: &Path) -> Result<OwnPermission, Error> {
        let args = [
            "api",
            "graphql",
            "-f",
            OWN_PERMISSION_HERE,
            "-F",
            "owner={owner}",
            "-F",
            "name={repo}",
        ];
        let said = self.run(dir, &args)?;
        let own: Graph = serde_json::from_str(&said).map_err(|error| Error::GhAnswer {
            asked: String::from("api graphql OwnPermission"),
            answer: self.answer_in_an_error(&said),
            why: error.to_string(),
        })?;
        Ok(own.data)
    }

    pub(crate) fn signed_in_here(&self, dir: &Path) -> Result<AccountRole, Error> {
        Ok(Roles::new(self, dir, "this repository").account_role(self.viewer_here(dir)?))
    }

    pub(crate) fn may_push(&self, dir: &Path) -> Result<Option<bool>, Error> {
        let own = match self.viewer_here(dir) {
            Err(Error::Tool(error)) if refuses_the_query(&error) => return Ok(None),
            own => own?,
        };
        Ok(own
            .repository
            .and_then(|own| own.viewer_permission)
            .map(|permission| VIEWER_PERMISSIONS_THAT_PUSH.contains(&permission.as_str())))
    }
}

fn refuses_the_query(error: &ToolError) -> bool {
    let ToolError::Failed { stderr, .. } = error else {
        return false;
    };
    let answered = stderr
        .lines()
        .any(|line| line.starts_with(GITHUBS_WORDS_SHOWN_BY_GH));
    let refused = stderr.contains(FORBIDDEN) || !stderr.contains(ANY_STATUS);
    answered && refused && !stderr.contains(GITHUBS_OWN_FAULT) && error.unanswered().is_none()
}

fn refused_with(error: &ToolError, status: &str) -> bool {
    matches!(error, ToolError::Failed { stderr, .. } if stderr.contains(status))
}
