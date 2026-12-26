use serde_json::{Value, json};

pub const PULL_REQUEST_ANSWER_FILE: &str = file!();

pub fn changed(mut answer: Value, changes: Value) -> Value {
    if let (Value::Object(answer), Value::Object(changes)) = (&mut answer, changes) {
        answer.extend(changes);
    }
    answer
}

pub fn page(nodes: &[Value]) -> Value {
    let cursor = (!nodes.is_empty()).then_some("END");
    json!({"totalCount": nodes.len(), "pageInfo": {"hasNextPage": false, "endCursor": cursor}, "nodes": nodes})
}

pub fn account(kind: &str, login: &str) -> Value {
    json!({"__typename": kind, "login": login})
}

pub fn user(login: &str) -> Value {
    account("User", login)
}

pub fn open_pull_request(changes: Value) -> Value {
    let ready = json!({
        "id": "PR_7", "number": 7, "url": "https://github.com/o/r/pull/7", "title": "Fix the lamp", "body": "",
        "state": "OPEN", "isDraft": false, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
        "reviewDecision": null, "headRefOid": "c1", "headRefName": "fix-lamp", "baseRefName": "main",
        "baseRef": {"target": {"oid": "b1"}, "refUpdateRule": null, "rules": page(&[])},
        "author": user("ada"), "reviewRequests": page(&[]), "latestOpinionatedReviews": page(&[]),
        "reviewThreads": page(&[]), "commits": {"nodes": [{"commit": {"statusCheckRollup": null}}]},
    });
    changed(ready, changes)
}

pub fn answer_with(pull_request: Value) -> Value {
    json!({"data": {"viewer": user("ada"), "repository": {"pullRequest": pull_request}}})
}

pub fn commits_with(checks: Value) -> Value {
    json!({"nodes": [{"commit": {"statusCheckRollup": {"contexts": checks}}}]})
}

pub fn passed_check(name: &str, changes: Value) -> Value {
    let passed = json!({
        "__typename": "CheckRun", "id": name, "name": name, "status": "COMPLETED", "conclusion": "SUCCESS",
        "startedAt": "2026-01-02T03:04:05Z", "detailsUrl": format!("https://github.com/o/r/runs/{name}"),
        "isRequired": true,
        "checkSuite": {"app": {"slug": "github-actions"}, "workflowRun": {"event": "push", "workflow": {"name": "ci"}}},
    });
    changed(passed, changes)
}

pub fn passed_status(name: &str, changes: Value) -> Value {
    let passed = json!({
        "__typename": "StatusContext", "id": name, "context": name, "state": "SUCCESS", "targetUrl": null,
        "isRequired": true,
    });
    changed(passed, changes)
}

pub fn approval(by: &str, changes: Value) -> Value {
    let approved = json!({
        "state": "APPROVED", "url": "https://github.com/o/r/pull/7#r1", "author": user(by), "commit": {"oid": "c1"},
    });
    changed(approved, changes)
}

pub fn open_thread(id: &str, opened_by: Value, latest_by: Value, says: &str) -> Value {
    json!({
        "isResolved": false, "isOutdated": false, "path": "src/lamp.rs", "line": 12,
        "opening": {"nodes": [{
            "id": id, "url": format!("https://github.com/o/r/pull/7#{id}"), "body": says, "author": opened_by,
        }]},
        "latest": {"nodes": [{"author": latest_by}]},
    })
}

pub fn review_asked_of(reviewer: Value) -> Value {
    json!({"requestedReviewer": reviewer})
}

pub fn team(slug: &str) -> Value {
    json!({"__typename": "Team", "combinedSlug": slug})
}

pub fn base_requiring(checks: &[&str]) -> Value {
    let checks: Vec<Value> = checks.iter().map(|name| json!({"context": name})).collect();
    json!({
        "target": {"oid": "b1"},
        "refUpdateRule": {"requiredStatusCheckContexts": null},
        "rules": page(&[
            json!({"parameters": null}),
            json!({"parameters": {"__typename": "RequiredStatusChecksParameters", "requiredStatusChecks": checks}}),
        ]),
    })
}

pub fn answer_with_one_of_each() -> Value {
    let asked = [
        user("bob"),
        account("Bot", "lint-app"),
        account("Mannequin", "moved"),
        team("o/lamps"),
    ];
    answer_with(open_pull_request(json!({
        "baseRef": base_requiring(&["build"]),
        "reviewRequests": page(&asked.map(review_asked_of)),
        "latestOpinionatedReviews": page(&[approval("eve", json!({}))]),
        "reviewThreads": page(&[open_thread("RC_1", user("bob"), user("ada"), "why?")]),
        "commits": commits_with(page(&[passed_check("build", json!({})), passed_status("gate", json!({}))])),
    })))
}
