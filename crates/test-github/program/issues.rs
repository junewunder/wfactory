use std::cmp::Ordering;
use std::fs::File;
use std::time::{Duration, Instant};

use crate::github::GitHub;
use crate::held_issues;
use crate::words::{Words, last_part, quoted};
use crate::{Answer, Refused, says};

const MOST_IN_ONE_ANSWER: usize = 1000;
const LAST_CREATED: &str = "last_created";
const BEFORE_THE_FIRST_CREATED: &str = "99";
const BETWEEN_LOOKS: Duration = Duration::from_millis(50);
const PATIENCE: Duration = Duration::from_secs(300);

pub fn list(github: &GitHub, words: &Words) -> Answer {
    if held_issues::are_held(github) {
        return held_issues::list(github, words);
    }
    let Some(rows) = github.text("issues-by-second")? else {
        return says(github.text_or("issues", "[]")?);
    };
    let search = words.flag("--search")?.unwrap_or_default();
    let from = search.rsplit_once("created:>=").map(|(_, from)| from);
    let from = from.unwrap_or_default();
    if !from.is_empty() {
        github.refuses_as_told_in("refuse_further_pages")?;
    }
    let limit = words.flag("--limit")?.unwrap_or_default();
    let limit: usize = limit.parse().map_err(|error| {
        Refused::because(format!(
            "the fake gh was given --limit {limit:?}, not a count: {error}"
        ))
    })?;
    let mut rows: Vec<(&str, &str)> = rows
        .lines()
        .map(|row| row.split_once('\t').unwrap_or((row, "")))
        .collect();
    let within_a_second =
        |a: &str, b: &str| -> Ordering { if from.is_empty() { a.cmp(b) } else { b.cmp(a) } };
    rows.sort_by(|a, b| a.0.cmp(b.0).then_with(|| within_a_second(a.1, b.1)));
    let listed: Vec<&str> = rows
        .into_iter()
        .filter(|(second, _)| *second >= from)
        .map(|(_, issue)| issue)
        .take(limit.min(MOST_IN_ONE_ANSWER))
        .collect();
    says(format!("[{}]", listed.join(",")))
}

pub fn create(github: &GitHub, words: &Words) -> Answer {
    if held_issues::are_held(github) {
        return held_issues::create(github, words);
    }
    let last = github.text_or(LAST_CREATED, BEFORE_THE_FIRST_CREATED)?;
    let last: u64 = last.parse().map_err(|error| {
        Refused::because(format!(
            "{LAST_CREATED} holds {last:?}, not an issue's number: {error}"
        ))
    })?;
    let number = last + 1;
    github.write(LAST_CREATED, &format!("{number}\n"))?;
    let labels: Vec<String> = words
        .every("--label")
        .map(|label| format!(r#"{{"name":{}}}"#, quoted(label)))
        .collect();
    let text = |flag| -> Answer<String> {
        let given = words.flag(flag)?.unwrap_or_default();
        Ok(quoted(given.trim_end_matches('\n')))
    };
    let created = format!(
        r#"{{"number":{number},"title":{},"body":{},"state":"OPEN","labels":[{}],"createdAt":"{}"}}"#,
        text("--title")?,
        text("--body")?,
        labels.join(","),
        github.now()?
    );
    let held = github.text_or("issues", "[]")?;
    let held = held.strip_suffix(']').unwrap_or(&held);
    let separator = if held == "[" { "" } else { "," };
    github.write("issues", &format!("{held}{separator}{created}]"))?;
    says(format!("https://github.test/o/r/issues/{number}"))
}

pub fn comment(github: &GitHub, words: &Words, lock: File) -> Answer {
    let said = words.flag("--body")?.unwrap_or_default();
    let said = quoted(said.trim_end_matches('\n'));
    github.append(
        &format!("issue_comments-{}", words.get(0)),
        &format!("{said}\n"),
    )?;
    drop(lock);
    let waits = github.has("comment_waits");
    let began = Instant::now();
    while waits && github.at("").is_dir() && !github.has("comment_goes") {
        if began.elapsed() >= PATIENCE {
            return Err(Refused::because(
                "waited 5 minutes in vain: the test to let the comment go on",
            ));
        }
        std::thread::sleep(BETWEEN_LOOKS);
    }
    Ok(())
}

pub fn view(github: &GitHub, words: &Words) -> Answer {
    let issue = words.get(0);
    let asked = words.joined();
    if asked.contains("--jq .id") {
        return says(format!("I_{issue}"));
    }
    if asked.contains("body") {
        for told in [&format!("issue_text-{}", last_part(issue)), "issue_text"] {
            if github.has(told) {
                return github.shows(told);
            }
        }
    }
    if let Some(held) = held_issues::numbered(github, last_part(issue))? {
        return held_issues::view(github, words, held);
    }
    let repo = words.flag("--repo")?.unwrap_or_default();
    let closes = format!("Closes {repo}#{issue}");
    let mut closed_by = Vec::new();
    for pull_request in github.pull_requests()? {
        let body = pull_request.text("body")?;
        if pull_request.is_open()? && body.lines().any(|line| line == closes) {
            let url = pull_request.url()?;
            closed_by.push(format!(
                r#"{{"number":{},"url":"{url}"}}"#,
                pull_request.number
            ));
        }
    }
    let closed = github.text_or("closed_issues", "")?;
    let state = if closed.lines().any(|closed| closed == issue) {
        "CLOSED"
    } else {
        "OPEN"
    };
    if github.has(&format!("close_after_view_{issue}")) {
        github.append("closed_issues", &format!("{issue}\n"))?;
    }
    says(format!(
        r#"{{"state":"{state}","closedByPullRequestsReferences":[{}]}}"#,
        closed_by.join(",")
    ))
}
