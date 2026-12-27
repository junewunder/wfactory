use crate::github::GitHub;
use crate::json::{Json, null, number, object, text};
use crate::pull_request::PullRequest;
use crate::words::{Words, last_part};
use crate::{Answer, Refused, says};

const FOLDER: &str = "issue";
const BEFORE_THE_FIRST: u64 = 100;
const CLOSES: &str = "Closes ";
const ASKED_BY_NUMBER: &str = "issue(number:";
pub const ASKS_FOR_RECORDS: &str = "query IssueRecords";
pub const ASKS_FOR_STATES: &str = "query IssueStates";

pub fn are_held(github: &GitHub) -> bool {
    github.at(FOLDER).is_dir()
}

pub fn numbered(github: &GitHub, number: &str) -> Answer<Option<Json>> {
    let held = github.text(&format!("{FOLDER}/{number}"))?;
    held.map(|held| Json::read(&held)).transpose()
}

pub fn list(github: &GitHub, words: &Words) -> Answer {
    let search = words.flag("--search")?.unwrap_or_default();
    let labels: Vec<Json> = search
        .split(' ')
        .filter_map(|part| part.strip_prefix("label:"))
        .map(|name| object([("name", text(name.trim_matches('"')))]))
        .collect();
    let mut listed = Vec::new();
    for file in github.files_in(FOLDER)? {
        let issue = Json::read(&github.needed(&file)?)?;
        let has = issue.list_of("labels");
        if is_open(&issue)? && labels.iter().all(|label| has.contains(label)) {
            listed.push(issue);
        }
    }
    says(Json::List(listed).to_string())
}

pub fn view(github: &GitHub, words: &Words, mut issue: Json) -> Answer {
    let repo = words.flag("--repo")?.unwrap_or_default();
    let mut closed_by = Vec::new();
    for pull_request in closing(github, repo, last_part(words.get(0)))? {
        closed_by.push(object([
            ("number", Json::Word(pull_request.number.clone())),
            ("url", text(pull_request.url()?)),
        ]));
    }
    issue.set("closedByPullRequestsReferences", Json::List(closed_by));
    issue.set("stateReason", reason(&issue)?);
    says(issue.to_string())
}

pub fn create(github: &GitHub, words: &Words) -> Answer {
    let held = github.entries(FOLDER)?;
    let numbers = held.iter().filter_map(|entry| entry.name.parse().ok());
    let created = numbers.max().unwrap_or(BEFORE_THE_FIRST) + 1;
    let given = |flag| -> Answer<Json> {
        let given = words.flag(flag)?.unwrap_or_default();
        Ok(text(given.trim_end_matches('\n')))
    };
    let labels = words.every("--label");
    let labels = labels
        .map(|label| object([("name", text(label))]))
        .collect();
    let url = format!("https://github.test/o/r/issues/{created}");
    let mut issue = object([
        ("number", number(created)),
        ("title", given("--title")?),
        ("body", given("--body")?),
        ("state", text("OPEN")),
        ("url", text(&url)),
        ("labels", Json::List(labels)),
        ("assignees", Json::List(Vec::new())),
        ("createdAt", text(github.now()?)),
    ]);
    if github.login.is_some() {
        issue.set("author", Json::read(&github.viewer()?)?);
    }
    github.write(&format!("{FOLDER}/{created}"), &issue.to_string())?;
    says(url)
}

pub fn named_in<'t>(github: &GitHub, body: &'t str) -> Answer<Vec<(&'t str, Json)>> {
    let named = body.lines().filter_map(|line| {
        let (_, number) = line.strip_prefix(CLOSES)?.rsplit_once('#')?;
        Some(number)
    });
    let mut issues = Vec::new();
    for number in named {
        issues.extend(numbered(github, number)?.map(|issue| (number, issue)));
    }
    Ok(issues)
}

pub fn close_named_in(github: &GitHub, body: &str) -> Answer {
    for (number, mut issue) in named_in(github, body)? {
        is_closed(github, number, &mut issue)?;
    }
    Ok(())
}

fn is_closed(github: &GitHub, number: &str, issue: &mut Json) -> Answer {
    issue.set("state", text("CLOSED"));
    github.write(&format!("{FOLDER}/{number}"), &issue.to_string())
}

pub fn close(github: &GitHub, words: &Words) -> Answer {
    let number = last_part(words.get(0));
    let Some(mut issue) = numbered(github, number)? else {
        return Err(Refused::because(format!("no issue {number}")));
    };
    is_closed(github, number, &mut issue)?;
    match words.flag("--comment")? {
        Some(said) => github.append(
            &format!("issue_comments-{number}"),
            &format!("{}\n", text(said)),
        ),
        None => Ok(()),
    }
}

pub fn records(github: &GitHub, words: &Words, viewer: &str) -> Answer {
    let repo = format!("{}/{}", words.field("owner"), words.field("name"));
    let viewer = Json::read(viewer)?;
    let asked = words.joined();
    let mut records = Vec::new();
    for asked in asked.split(ASKED_BY_NUMBER).skip(1) {
        let (asked, _) = asked.split_once(')').unwrap_or_default();
        let record = match numbered(github, asked)? {
            Some(issue) => record(github, &repo, asked, issue, viewer.clone())?,
            None => null(),
        };
        records.push((format!("i{asked}"), record));
    }
    let data = object([("viewer", viewer), ("repository", Json::Object(records))]);
    says(object([("data", data)]).to_string())
}

pub fn states(github: &GitHub, asked: &str) -> Answer {
    let mut states = Vec::new();
    for asked in asked.split(ASKED_BY_NUMBER).skip(1) {
        let (asked, _) = asked.split_once(')').unwrap_or_default();
        let Some(mut issue) = numbered(github, asked)? else {
            return Err(Refused::because(format!(
                "GraphQL: Could not resolve to an Issue with the number of {asked}."
            )));
        };
        issue.set("stateReason", reason(&issue)?);
        issue.set("timelineItems", object([("nodes", Json::List(Vec::new()))]));
        states.push((format!("i{asked}"), issue));
    }
    let data = object([("repository", Json::Object(states))]);
    says(object([("data", data)]).to_string())
}

fn record(github: &GitHub, repo: &str, asked: &str, mut issue: Json, author: Json) -> Answer<Json> {
    let nodes = |nodes| object([("nodes", Json::List(nodes))]);
    let mut closed_by = Vec::new();
    for pull_request in closing(github, repo, asked)? {
        closed_by.push(object([
            ("number", Json::Word(pull_request.number.clone())),
            ("state", text("OPEN")),
            ("headRefName", text(pull_request.branch()?)),
            (
                "isCrossRepository",
                Json::Word(pull_request.is_from_a_fork().to_string()),
            ),
            ("repository", object([("nameWithOwner", text(repo))])),
        ]));
    }
    let blocked_by = object([("totalCount", number(0)), ("nodes", Json::List(Vec::new()))]);
    issue.set("labels", nodes(issue.list_of("labels")));
    issue.set("assignees", nodes(issue.list_of("assignees")));
    issue.set("closedByPullRequestsReferences", nodes(closed_by));
    issue.set("blockedBy", blocked_by);
    if issue.get("author").is_none() {
        issue.set("author", author);
    }
    issue.set("editor", null());
    issue.set("lastEditedAt", null());
    Ok(issue)
}

fn closing<'a>(github: &'a GitHub, repo: &str, number: &str) -> Answer<Vec<PullRequest<'a>>> {
    let closes = format!("{CLOSES}{repo}#{number}");
    let mut closing = Vec::new();
    for pull_request in github.pull_requests()? {
        let body = pull_request.text("body")?;
        if pull_request.is_open()? && body.lines().any(|line| line == closes) {
            closing.push(pull_request);
        }
    }
    Ok(closing)
}

fn is_open(issue: &Json) -> Answer<bool> {
    Ok(issue.text_of("state")? == "OPEN")
}

fn reason(issue: &Json) -> Answer<Json> {
    Ok(if is_open(issue)? {
        null()
    } else {
        text("COMPLETED")
    })
}

pub fn edit_labels(github: &GitHub, words: &Words) -> Answer {
    let number = last_part(words.get(0));
    let Some(mut issue) = numbered(github, number)? else {
        return Err(Refused::because(format!("no issue {number}")));
    };
    let mut labels = issue.list_of("labels");
    let mut events = issue
        .get("labelings")
        .map(|history| history.list_of("nodes"))
        .unwrap_or_default();
    for name in words.every("--remove-label") {
        labels.retain(|label| label.text_of("name").ok() != Some(name));
    }
    for name in words.every("--add-label") {
        let label = object([("name", text(name))]);
        if !labels.contains(&label) {
            labels.push(label.clone());
            events.push(object([
                ("createdAt", text(github.now()?)),
                ("actor", Json::read(&github.viewer()?)?),
                ("label", label),
            ]));
        }
    }
    let page = object([
        ("hasPreviousPage", Json::Word("false".into())),
        ("startCursor", null()),
    ]);
    issue.set("labels", Json::List(labels));
    issue.set(
        "labelings",
        object([("nodes", Json::List(events)), ("pageInfo", page)]),
    );
    github.write(&format!("{FOLDER}/{number}"), &issue.to_string())
}
