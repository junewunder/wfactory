use crate::github::GitHub;
use crate::json::Json;
use crate::pull_request::PullRequest;
use crate::words::{Words, last_part};
use crate::{Answer, Refused};

pub const PERMISSIONS_THAT_PUSH: &[&str] = &["ADMIN", "MAINTAIN", "WRITE"];

impl GitHub {
    pub fn viewer_permission(&self) -> Answer<String> {
        let Some(login) = &self.login else {
            return self.text_or("viewer-permission", "WRITE");
        };
        let role = Json::read(&self.needed(&format!("accounts/{login}"))?)?;
        Ok(role.text_of("role_name")?.to_ascii_uppercase())
    }
}

pub fn check(github: &GitHub, group: &str, verb: &str, rest: &Words) -> Answer {
    let Some(login) = &github.login else {
        return Ok(());
    };
    let role = github.viewer_permission()?;
    let writes = PERMISSIONS_THAT_PUSH.contains(&role.as_str());
    let triages = writes || role == "TRIAGE";
    let allowed = match (group, verb) {
        ("issue" | "pr", "list" | "view" | "comment") | ("run", "view") => true,
        ("issue", "create") => triages || rest.flag("--label")?.is_none(),
        ("issue", "close" | "edit") => triages,
        ("pr", "create") => match rest.flag("--head")?.unwrap_or_default().split_once(':') {
            Some((owner, _)) => owner == login,
            None => writes,
        },
        ("pr", "edit" | "ready" | "close") => {
            writes || PullRequest::new(github, last_part(rest.get(0))).author()? == *login
        }
        ("pr", "merge") => writes,
        ("api", "graphql") => !rest.field("query").trim_start().starts_with("mutation") || writes,
        ("api", path) if path.contains("/collaborators/") || path.contains("/statuses/") => writes,
        ("api", path) if path.ends_with("/comments") => true,
        ("api", _) => rest.only_reads() || writes,
        _ => false,
    };
    if allowed {
        return Ok(());
    }
    let why = format!("gh: {login} ({role}) cannot call {group} {verb} (HTTP 403)\n");
    Err(Refused::saying(why))
}
