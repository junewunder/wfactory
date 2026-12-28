use crate::json::{Json, null, number, object, text};
use crate::state::State;
use crate::words::Words;
use crate::{Answer, Refused, says};

const OF_THE_REPOSITORY: &str = "repos/o/r/";
const VIEWER: &str = "keeper";
const FIRST_FILED: usize = 100;
const IDS_START_AT: usize = 9000;
const OWN_COMMENTS: &str = "OwnIssueComments";
const NOTHING: Json = Json::Object(Vec::new());

pub fn answers(state: &State, words: &Words) -> Answer {
    let _lock = state.locked()?;
    let mut calls = list(state, "calls")?;
    calls.push(Json::List(words.iter().map(text).collect()));
    save(state, "calls", &Json::List(calls))?;
    let issues = list(state, "issues")?;
    match (words.get(0), words.get(1)) {
        ("api", "graphql") if words.joined().contains("query OwnPermission") => {
            let permission = held(state, "permission")?.unwrap_or_else(|| text("WRITE"));
            let viewer = object([("login", text(VIEWER))]);
            let repository = object([("viewerPermission", permission)]);
            let data = object([("viewer", viewer), ("repository", repository)]);
            says(object([("data", data)]).to_string())
        }
        ("api", "graphql") if words.joined().contains("query QuestionComments") => {
            threads(state, words)
        }
        ("api", "graphql") if words.joined().contains(OWN_COMMENTS) => comments_on(state, words),
        ("api", "graphql") => authors(state, words, issues),
        ("issue", "list") => shows_open(&issues),
        ("issue", "view") => view(state, words, &issues),
        ("api", _) => {
            let mut paths = words
                .iter()
                .filter_map(|word| word.strip_prefix(OF_THE_REPOSITORY));
            let asked = paths.next().unwrap_or_default();
            if words.iter().any(|word| word == "POST" || word == "PATCH") {
                writes(state, asked, words, issues)
            } else {
                reads(state, asked, words, issues)
            }
        }
        (group, verb) => Err(Refused::does_not_know(&format!("{group} {verb}"))),
    }
}

fn held(state: &State, name: &str) -> Answer<Option<Json>> {
    let held = state.text(name)?;
    held.map(|held| Json::read(&held)).transpose()
}

fn list(state: &State, name: &str) -> Answer<Vec<Json>> {
    match held(state, name)? {
        None => Ok(Vec::new()),
        Some(Json::List(list)) => Ok(list),
        Some(other) => Err(Refused::because(format!(
            "the fake gh holds {other} as its {name}, not a list"
        ))),
    }
}

fn save(state: &State, name: &str, value: &Json) -> Answer {
    state.write(name, &value.to_string())
}

fn split_issue(state: &State) -> Answer<Json> {
    let mut issue = object([
        ("node_id", text("I_split")),
        ("title", text("Greet sooner")),
        (
            "labels",
            Json::List(vec![object([("name", text("wf-ready"))])]),
        ),
        ("by", text(VIEWER)),
    ]);
    if let Some(Json::Object(told)) = held(state, "split")? {
        for (name, value) in told {
            issue.set(&name, value);
        }
    }
    Ok(issue)
}

fn state_of(issue: &Json) -> Answer<&str> {
    match issue.get("state") {
        Some(_) => issue.text_of("state"),
        None => Ok("open"),
    }
}

fn authors(state: &State, words: &Words, mut issues: Vec<Json>) -> Answer {
    let account = |login: &str| object([("login", text(login)), ("__typename", text("User"))]);
    let asked: Vec<&str> = words.fields("ids[]").collect();
    issues.push(split_issue(state)?);
    let mut nodes = Vec::new();
    for issue in &issues {
        let id = issue.text_of("node_id")?;
        if asked.contains(&id) {
            nodes.push(object([
                ("id", text(id)),
                ("author", account(issue.text_of("by")?)),
                ("editor", null()),
                ("lastEditedAt", null()),
            ]));
        }
    }
    let data = object([("viewer", account(VIEWER)), ("nodes", Json::List(nodes))]);
    says(object([("data", data)]).to_string())
}

fn comments_on(state: &State, words: &Words) -> Answer {
    if !words.iter().any(|word| word == "--paginate") {
        return Err(refused("a list was read without all its pages"));
    }
    if let Some(why) = state.text("refuse_comment_read")? {
        return Err(refused(&why));
    }
    if state.text("deleted_issue")?.as_deref() == Some(words.field("number")) {
        let repository = object([("issue", null())]);
        return says(object([("data", object([("repository", repository)]))]).to_string());
    }
    let page = |nodes, more: bool| {
        let info = object([("hasNextPage", Json::Word(more.to_string()))]);
        let comments = object([("nodes", Json::List(nodes)), ("pageInfo", info)]);
        let issue = object([("comments", comments)]);
        let repository = object([("issue", issue)]);
        object([("data", object([("repository", repository)]))]).to_string()
    };
    let mut pages = String::new();
    let mut nodes = Vec::new();
    for node in comment_nodes(state, words.field("number"))? {
        pages.push_str(&page(nodes, true));
        nodes = vec![node];
    }
    if state.text("omit_last_page")?.is_none() {
        pages.push_str(&page(nodes, false));
    }
    says(pages)
}

fn threads(state: &State, words: &Words) -> Answer {
    let mut repository = NOTHING;
    let deleted = state.text("deleted_issue")?;
    for asked in words.field("query").split(":issue(number:").skip(1) {
        let (number, _) = asked
            .split_once(')')
            .ok_or_else(|| refused("expected an issue number"))?;
        let alias = format!("i{number}");
        if deleted.as_deref() == Some(number) {
            repository.set(&alias, null());
            continue;
        }
        let mut nodes = comment_nodes(state, number)?;
        let more = nodes.len() > 100;
        nodes.truncate(100);
        let info = object([("hasNextPage", Json::Word(more.to_string()))]);
        let comments = object([("nodes", Json::List(nodes)), ("pageInfo", info)]);
        repository.set(&alias, object([("comments", comments)]));
    }
    says(object([("data", object([("repository", repository)]))]).to_string())
}

fn comment_nodes(state: &State, issue: &str) -> Answer<Vec<Json>> {
    let on = text(format!("issues/{issue}/comments"));
    let by_others = held(state, "comments_by_others")?.unwrap_or(Json::List(Vec::new()));
    let account = |login: &str| object([("login", text(login)), ("__typename", text("User"))]);
    let mut nodes = Vec::new();
    for (at, comment) in list(state, "comments")?.into_iter().enumerate() {
        let id = at + 1;
        let Json::List(held) = comment else { continue };
        let [path, body, extra @ ..] = held.as_slice() else {
            continue;
        };
        if *path != on {
            continue;
        }
        let own = !matches!(&by_others, Json::List(ids) if ids.contains(&number(id as u64)));
        let mut node = object([
            ("fullDatabaseId", text(id.to_string())),
            ("createdAt", text("2026-12-02T08:00:00Z")),
            ("body", body.clone()),
            ("viewerDidAuthor", Json::Word(own.to_string())),
            (
                "url",
                text(format!(
                    "https://github.test/o/r/issues/{issue}#issuecomment-{id}"
                )),
            ),
            ("author", account(if own { VIEWER } else { "another" })),
            ("editor", null()),
            ("lastEditedAt", null()),
        ]);
        if let [Json::Object(fields)] = extra {
            for (key, value) in fields {
                node.set(key, value.clone());
            }
        }
        nodes.push(node);
    }
    Ok(nodes)
}

fn shows_open(issues: &[Json]) -> Answer {
    let shown = issues.iter().map(|issue| {
        let number = issue.needed("number")?.clone();
        let url = format!("https://github.test/o/r/issues/{number}");
        Ok(object([
            ("id", issue.needed("node_id")?.clone()),
            ("number", number),
            ("title", issue.needed("title")?.clone()),
            ("body", issue.needed("body")?.clone()),
            ("state", text("OPEN")),
            ("url", text(url)),
            ("parent", null()),
            ("createdAt", text("2026-12-01T08:00:00Z")),
            ("closedAt", null()),
        ]))
    });
    says(Json::List(shown.collect::<Answer<_>>()?).to_string())
}

fn numbered<'a>(issues: &'a [Json], number: &str) -> Option<&'a Json> {
    issues.iter().find(|issue| {
        issue
            .get("number")
            .is_some_and(|held| held.is_number(number))
    })
}

fn view(state: &State, words: &Words, issues: &[Json]) -> Answer {
    let number = words.get(2);
    let issue = match numbered(issues, number) {
        Some(issue) => issue.clone(),
        None => split_issue(state)?,
    };
    if words.iter().any(|word| word == "--jq") {
        return says(issue.text_of("node_id")?);
    }
    let shown = object([
        ("number", Json::Word(number.to_owned())),
        ("title", issue.needed("title")?.clone()),
        ("state", text(state_of(&issue)?.to_uppercase())),
        ("labels", issue.needed("labels")?.clone()),
    ]);
    says(shown.to_string())
}

fn reads(state: &State, asked: &str, words: &Words, issues: Vec<Json>) -> Answer {
    let (path, query) = asked.split_once('?').unwrap_or((asked, ""));
    let parts: Vec<&str> = path.split('/').collect();
    if let ["collaborators", login, "permission"] = parts[..] {
        let can_push = list(state, "approvers")?.contains(&text(login));
        let role = if can_push { "write" } else { "read" };
        return says(object([("permission", text(role)), ("role_name", text(role))]).to_string());
    }
    if let ["issues", number] = parts[..] {
        let issue = numbered(&issues, number);
        let issue = issue.ok_or_else(|| refused("HTTP 404: Not Found"))?;
        return says(issue.to_string());
    }
    if !words.iter().any(|word| word == "--paginate") {
        return Err(refused("a list was read without all its pages"));
    }
    let listed = match parts[..] {
        ["issues"] => {
            let wanted = query
                .split('&')
                .find_map(|part| part.strip_prefix("state="));
            let wanted = wanted.unwrap_or("open");
            let mut listed = Vec::new();
            for issue in issues {
                if wanted == "all" || state_of(&issue)? == wanted {
                    listed.push(issue);
                }
            }
            listed
        }
        ["issues", number, "events"] => held(state, "events")?.unwrap_or(NOTHING).list_of(number),
        _ if names_links(&parts) => {
            let linked = held(state, "links")?.unwrap_or(NOTHING).list_of(path);
            let is_linked = |issue: &Json| issue.get("id").is_some_and(|id| linked.contains(id));
            issues.into_iter().filter(is_linked).collect()
        }
        _ => return Err(Refused::does_not_know(&format!("api {asked}"))),
    };
    let one_to_a_page = |item| Json::List(vec![item]).to_string();
    let pages: String = listed.into_iter().map(one_to_a_page).collect();
    says(if pages.is_empty() { "[]" } else { &pages })
}

fn names_links(parts: &[&str]) -> bool {
    matches!(
        parts,
        ["issues", _, "sub_issues"] | ["issues", _, "dependencies", "blocked_by"]
    )
}

fn refused(why: &str) -> Refused {
    Refused::because(format!("gh: {why}"))
}

enum Fault {
    None,
    Refused,
    AnswerLost,
}

fn fault_at_this_write(state: &State) -> Answer<Fault> {
    let mut fault = held(state, "fault")?.unwrap_or(NOTHING);
    let left = match fault.get("write") {
        Some(Json::Word(left)) => left.parse::<i64>().unwrap_or_default(),
        _ => 0,
    } - 1;
    fault.set("write", Json::Word(left.to_string()));
    save(state, "fault", &fault)?;
    if left != 0 {
        return Ok(Fault::None);
    }
    let lands = fault.needed("lands")? == &Json::Word(String::from("true"));
    Ok(if lands {
        Fault::AnswerLost
    } else {
        Fault::Refused
    })
}

fn writes(state: &State, path: &str, words: &Words, issues: Vec<Json>) -> Answer {
    if let Some(why) = state.text("refuse_write")? {
        return Err(refused(&why));
    }
    let fault = fault_at_this_write(state)?;
    if matches!(fault, Fault::Refused) {
        return Err(refused("HTTP 422: refused"));
    }
    let parts: Vec<&str> = path.split('/').collect();
    match parts[..] {
        ["issues"] => files(state, words, issues)?,
        ["issues", _, "comments"] => {
            let mut comments = list(state, "comments")?;
            comments.push(Json::List(vec![text(path), text(words.field("body"))]));
            save(state, "comments", &Json::List(comments))?;
        }
        ["issues", "comments", id] if words.asks_to("PATCH") => {
            let mut comments = list(state, "comments")?;
            let held = id.parse::<usize>().ok().and_then(|id| id.checked_sub(1));
            let held = held.and_then(|at| comments.get_mut(at));
            let Some(Json::List(held)) = held else {
                return Err(refused("HTTP 404: Not Found"));
            };
            held.truncate(1);
            held.push(text(words.field("body")));
            save(state, "comments", &Json::List(comments))?;
        }
        ["issues", number, "labels"] => labels(state, number, words.field("labels[]"), issues)?,
        _ if names_links(&parts) => links(state, path, words)?,
        _ => return Err(Refused::does_not_know(&format!("api {path}"))),
    }
    match fault {
        Fault::AnswerLost => Err(refused("the answer was lost")),
        Fault::None | Fault::Refused => Ok(()),
    }
}

fn files(state: &State, words: &Words, mut issues: Vec<Json>) -> Answer {
    let filed = FIRST_FILED + issues.len();
    let labels = words.fields("labels[]");
    let labels = labels.map(|label| object([("name", text(label))]));
    let issue = object([
        ("id", number((IDS_START_AT + filed) as u64)),
        ("node_id", text(format!("I_wf_{filed}"))),
        ("number", number(filed as u64)),
        ("title", text(words.field("title"))),
        ("body", text(words.field("body"))),
        ("labels", Json::List(labels.collect())),
        ("by", text(VIEWER)),
    ]);
    issues.push(issue.clone());
    save(state, "issues", &Json::List(issues))?;
    says(issue.to_string())
}

fn labels(state: &State, number: &str, label: &str, mut issues: Vec<Json>) -> Answer {
    let has_the_number = |issue: &&mut Json| {
        let held = issue.get("number");
        held.is_some_and(|held| held.is_number(number))
    };
    let issue = issues.iter_mut().find(has_the_number);
    let issue = issue.ok_or_else(|| refused("HTTP 404: Not Found"))?;
    let label = object([("name", text(label))]);
    let mut labels = issue.list_of("labels");
    if labels.contains(&label) {
        return Err(refused("the issue has the label already"));
    }
    labels.push(label.clone());
    issue.set("labels", Json::List(labels));
    save(state, "issues", &Json::List(issues))?;
    let event = object([("event", text("labeled")), ("label", label)]);
    adds(state, "events", number, event)
}

fn links(state: &State, path: &str, words: &Words) -> Answer {
    let field = words.flag("-F")?.unwrap_or_default();
    let (_, id) = field.split_once('=').unwrap_or_default();
    let id = Json::read(id)?;
    let links = held(state, "links")?.unwrap_or(NOTHING);
    if links.list_of(path).contains(&id) {
        return Err(refused("HTTP 422: the link is there already"));
    }
    adds(state, "links", path, id)
}

fn adds(state: &State, name: &str, key: &str, item: Json) -> Answer {
    let mut held = held(state, name)?.unwrap_or(NOTHING);
    let mut items = held.list_of(key);
    items.push(item);
    held.set(key, Json::List(items));
    save(state, name, &held)
}
