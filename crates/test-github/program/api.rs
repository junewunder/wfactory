use crate::github::GitHub;
use crate::held_issues;
use crate::pull_request::PullRequest;
use crate::words::{Words, last_part, quoted};
use crate::{Answer, Refused, says};

const OF_THIS_REPOSITORY: &str = "repos/{owner}/{repo}/";
const PUSHED_BY_FORCE: &str = "activity?ref=refs/heads/main&activity_type=force_push&";
const PUSHED_TO: &str = "activity?ref=refs/heads/";
const ONLY_THE_LAST: &str = "&per_page=1";
const NAMED_REPOSITORY: &str = "repos/o/r/collaborators/";
const OWN_PERMISSION: &str = "viewerPermission";
const PERMISSIONS_THAT_PUSH: [&str; 3] = ["ADMIN", "MAINTAIN", "WRITE"];
const FIRST_COMMENT: usize = 7000;
const REPORTED_CHECKS: &str = "query ReportedChecks(";
const CHECKS_OF_A_COMMIT: &str = "object(oid:$commit)";
const IN_THE_MERGE_QUEUE: &str = "isInMergeQueue";
const MERGED_PULL_REQUESTS: &str = "query MergedPullRequests(";
const EARLIER_LABELINGS: &str = "query IssueLabelings(";
const REMARKS: &str = "query Remarks(";
const ONLY_THE_VIEWER: &str = "{viewer{login __typename}}";

pub fn answers(github: &GitHub, path: &str, words: &Words) -> Answer {
    match path {
        "graphql" => return graphql(github, words),
        "rate_limit" => return says("{}"),
        _ => {}
    }
    if path.starts_with("repos/") && path.contains("/statuses/") {
        return reports_a_status(github, last_part(path), words);
    }
    if let Some(login) = path.strip_prefix("users/") {
        return profile(github, login);
    }
    let unknown = || Err(Refused::does_not_know(&format!("api {path}")));
    if let Some(asked) = path.strip_prefix(NAMED_REPOSITORY) {
        return match asked.strip_suffix("/permission") {
            Some(login) => whole_permission(github, login),
            None => unknown(),
        };
    }
    let Some(path) = path.strip_prefix(OF_THIS_REPOSITORY) else {
        return unknown();
    };
    if path.starts_with(PUSHED_BY_FORCE) {
        return github.shows_if_there("moved_back_from");
    }
    if let Some(branch) = path.strip_prefix(PUSHED_TO) {
        let branch = branch.trim_end_matches(ONLY_THE_LAST).replace('/', "-");
        return says(github.text_or(&format!("pushed-to-{branch}"), "[]")?);
    }
    let parts: Vec<&str> = path.split('/').collect();
    match parts[..] {
        ["collaborators", login, "permission"] => permission(github, login),
        ["issues", "comments", comment] => {
            let text = github.needed(&format!("comments/{comment}"))?;
            let text = quoted(&text);
            says(format!(r#"{{"id":"IC_wf_{comment}","text":{text}}}"#))
        }
        ["issues", number, "comments"] => comments(github, number, words),
        ["pulls", _, asked] if asked.starts_with("comments") => {
            github.refuses_as_told_in("refuse-inline")?;
            github.shows_if_there("inline")
        }
        ["pulls", number] => pull_request(github, number),
        ["check-runs", run] => says(github.text_or(
            &format!("check-run-{run}"),
            r#"{"output":{"title":null,"summary":null,"text":null,"annotations_count":0}}"#,
        )?),
        ["check-runs", run, asked] if asked.starts_with("annotations") => {
            says(github.text_or(&format!("notes-{run}"), "[]")?)
        }
        ["actions", "jobs", ..] => says("7"),
        ["actions", "runs", ..] if github.has("run") => github.shows("run"),
        ["actions", "runs", ..] => {
            let viewer = github.viewer()?;
            says(format!(
                r#"{{"actor":{viewer},"triggering_actor":{viewer},"repository":{{"full_name":"o/r"}},"head_repository":{{"full_name":"o/r"}}}}"#
            ))
        }
        _ => unknown(),
    }
}

fn permission(github: &GitHub, login: &str) -> Answer {
    if github.has(&format!("unknown-{login}")) {
        return Err(Refused::because("gh: Not Found (HTTP 404)"));
    }
    says(github.text_or(&format!("permission-{login}"), "write")?)
}

fn not_found() -> Refused {
    Refused::because("gh: Not Found (HTTP 404)")
}

fn whole_permission(github: &GitHub, login: &str) -> Answer {
    github.refuses_as_told_in("refuse-permission")?;
    let own = github.text_or("viewer-permission", "WRITE")?;
    if !PERMISSIONS_THAT_PUSH.contains(&own.as_str()) {
        return Err(Refused::because(
            "gh: Must have push access to view collaborator permission. (HTTP 403)",
        ));
    }
    says(
        github
            .text(&format!("accounts/{login}"))?
            .ok_or_else(not_found)?,
    )
}

fn profile(github: &GitHub, login: &str) -> Answer {
    let kind = github
        .text(&format!("profiles/{login}"))?
        .ok_or_else(not_found)?;
    says(format!(r#"{{"login":"{login}","type":"{kind}"}}"#))
}

fn graphql(github: &GitHub, words: &Words) -> Answer {
    let asked = words.joined();
    let viewer = github.viewer()?;
    if held_issues::are_held(github) && asked.contains(held_issues::ASKS_FOR_RECORDS) {
        return held_issues::records(github, words, &viewer);
    }
    if held_issues::are_held(github) && asked.contains(held_issues::ASKS_FOR_STATES) {
        return held_issues::states(github, &asked);
    }
    if asked.contains(EARLIER_LABELINGS) {
        return github.shows(&format!("labelings-{}", words.field("before")));
    }
    if asked.contains(OWN_PERMISSION) {
        github.refuses_as_told_in("refuse-own-permission")?;
        let own = github.text_or("viewer-permission", "WRITE")?;
        return says(format!(
            r#"{{"data":{{"viewer":{viewer},"repository":{{"viewerPermission":"{own}"}}}}}}"#
        ));
    }
    if asked.contains("nodes(ids") {
        let mut nodes = Vec::new();
        for id in words.fields("ids[]") {
            let who = match github.text(&format!("written/{id}"))? {
                Some(who) => who,
                None if id.contains("_wf_") => {
                    format!(r#""author":{viewer},"editor":null,"lastEditedAt":null"#)
                }
                None => {
                    return Err(Refused::because(format!(
                        "gh: Could not resolve to a node with the global id of '{id}'"
                    )));
                }
            };
            nodes.push(format!(r#"{{"id":"{id}",{who}}}"#));
        }
        let nodes = nodes.join(",");
        return says(format!(
            r#"{{"data":{{"viewer":{viewer},"nodes":[{nodes}]}}}}"#
        ));
    }
    let asks_for_a_node = asked.split_once("node(id:");
    if asks_for_a_node.is_some_and(|(_, of_it)| of_it.contains("authorAssociation")) {
        return says(r#"{"data":{"node":{"authorAssociation":"OWNER"}}}"#);
    }
    if asked.contains(ONLY_THE_VIEWER) {
        return says(format!(r#"{{"data":{{"viewer":{viewer}}}}}"#));
    }
    if asked.contains(IN_THE_MERGE_QUEUE) {
        let queued = PullRequest::new(github, words.field("number")).has("queued");
        return says(queued.to_string());
    }
    if asked.contains(MERGED_PULL_REQUESTS) {
        return merged_pull_requests(github, &asked);
    }
    if asked.contains(REMARKS) {
        return remarks(github, words.field("number"));
    }
    if asked.contains(REPORTED_CHECKS) {
        let nodes = checks_of(github, words.field("commit"))?;
        return says(format!(
            r#"{{"data":{{"viewer":{viewer},"repository":{{"object":{{"statusCheckRollup":{{"contexts":{{"nodes":{nodes}}}}}}}}}}}}}"#
        ));
    }
    if asked.contains(CHECKS_OF_A_COMMIT) {
        return says(checks_of(github, words.field("commit"))?);
    }
    github.shows(if asked.contains("--cache") {
        "listing"
    } else {
        "fresh"
    })
}

fn merged_pull_requests(github: &GitHub, asked: &str) -> Answer {
    let numbers = asked
        .split("pullRequest(number:")
        .skip(1)
        .filter_map(|rest| rest.split_once(')'))
        .map(|(number, _)| number);
    let (mut shown, mut unknown) = (Vec::new(), None);
    for number in numbers {
        let pull_request = PullRequest::new(github, number);
        if !pull_request.is_there() {
            shown.push(format!(r#""p{number}":null"#));
            unknown = Some(number);
            continue;
        }
        let merged_at = match pull_request.text("merged_at")? {
            at if at.is_empty() => String::from("null"),
            at => quoted(&at),
        };
        shown.push(format!(
            r#""p{number}":{{"state":"{}","baseRefName":{},"mergedAt":{merged_at},"mergeCommit":{}}}"#,
            pull_request.text("state")?,
            quoted(&github.text_or(&pull_request.file("base"), "main")?),
            pull_request.merge()?,
        ));
    }
    says(format!(
        r#"{{"data":{{"repository":{{{}}}}}}}"#,
        shown.join(",")
    ))?;
    match unknown {
        Some(number) => Err(Refused::because(format!(
            "gh: Could not resolve to a PullRequest with the number of {number}."
        ))),
        None => Ok(()),
    }
}

fn remarks(github: &GitHub, number: &str) -> Answer {
    let pull_request = PullRequest::new(github, number);
    let viewer = github.viewer()?;
    let by_the_viewer = |id: &str, text: &str| -> Answer<String> {
        Ok(format!(
            r#"{{"id":"{id}","url":"{}#{id}","body":{},"createdAt":"{}","author":{viewer}}}"#,
            pull_request.url()?,
            quoted(text),
            github.now()?,
        ))
    };
    let made = |kind: &str| -> Answer<Vec<String>> {
        let made = github.files_in(&pull_request.file(kind))?;
        made.iter().map(|one| github.needed(one)).collect()
    };
    let mut comments = made("remarks-comments")?;
    let said = pull_request.text("said")?;
    if !said.is_empty() {
        comments.push(by_the_viewer("IC_wf_said", &said)?);
    }
    for posted in github.files_in(&format!("comments_on-{number}"))? {
        let id = last_part(&posted);
        let text = github.needed(&format!("comments/{id}"))?;
        comments.push(by_the_viewer(&format!("IC_wf_{id}"), &text)?);
    }
    let page = |nodes: Vec<String>| {
        format!(
            r#"{{"pageInfo":{{"hasNextPage":false,"endCursor":null}},"nodes":[{}]}}"#,
            nodes.join(",")
        )
    };
    says(format!(
        r#"{{"data":{{"repository":{{"pullRequest":{{"id":"PR_wf_{number}","isCrossRepository":{},"reviews":{},"comments":{},"reviewThreads":{}}}}}}}}}"#,
        pull_request.is_from_a_fork(),
        page(made("remarks-reviews")?),
        page(comments),
        page(made("remarks-threads")?),
    ))
}

fn checks_of(github: &GitHub, commit: &str) -> Answer<String> {
    let told = format!("checks.{commit}");
    let mut asked = PullRequest::new(github, "");
    for pull_request in github.pull_requests()? {
        if pull_request.has(&told) {
            asked = pull_request;
        }
    }
    asked.checks(commit)
}

fn comments(github: &GitHub, number: &str, words: &Words) -> Answer {
    let on_this_one = format!("comments_on-{number}");
    let url = PullRequest::new(github, number).url()?;
    if words.field("body").is_empty() {
        let mut listed = github.files_in(&on_this_one)?;
        listed.sort();
        let mut shown = Vec::new();
        for file in listed {
            let comment = last_part(&file);
            let text = quoted(&github.needed(&format!("comments/{comment}"))?);
            shown.push(format!(
                r#"{{"id":"IC_wf_{comment}","text":{text},"link":"{url}#issuecomment-{comment}"}}"#
            ));
        }
        return says(shown.join("\n"));
    }
    github.makes_folder(&on_this_one)?;
    github.makes_folder("comments")?;
    let comment = FIRST_COMMENT + github.files_in("comments")?.len();
    github.write(&format!("comments/{comment}"), words.field("body"))?;
    github.write(&format!("{on_this_one}/{comment}"), "")?;
    says(format!("{url}#issuecomment-{comment}"))
}

fn reports_a_status(github: &GitHub, head: &str, words: &Words) -> Answer {
    let context = words.field("context");
    let state = words.field("state").to_ascii_uppercase();
    let target = words.field("target_url");
    let folder = format!("statuses/{head}");
    let now = github.now()?;
    github.makes_folder(&folder)?;
    github.write(
        &format!("{folder}/{}", context.replace('/', "-")),
        &format!(
            r#"{{"__typename":"StatusContext","context":"{context}","state":"{state}","targetUrl":"{target}","startedAt":"{now}"}}"#
        ),
    )
}

fn pull_request(github: &GitHub, number: &str) -> Answer {
    let pull_request = PullRequest::new(github, number);
    let state = pull_request.text("state")?;
    let (state, merged) = match state.as_str() {
        "OPEN" => ("open", false),
        "CLOSED" => ("closed", false),
        "MERGED" => ("closed", true),
        _ => {
            return Err(Refused::because(format!(
                "pull request {number} is in no state the fake gh knows: {state:?}"
            )));
        }
    };
    let body = quoted(&pull_request.text("body")?);
    says(format!(
        r#"{{"state":"{state}","merged":{merged},"body":{body}}}"#
    ))
}
