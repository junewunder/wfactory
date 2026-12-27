use std::cmp::Reverse;

use crate::github::GitHub;
use crate::pull_request::PullRequest;
use crate::words::{Words, last_part, quoted};
use crate::{Answer, Refused, says};

fn named<'a>(github: &'a GitHub, words: &Words) -> PullRequest<'a> {
    PullRequest::new(github, last_part(words.get(0)))
}

pub fn list(github: &GitHub, words: &Words) -> Answer {
    if github.has("empty-lists") {
        return says("[]");
    }
    let listed = match words.flag("--head")? {
        None | Some("") => open(github)?,
        Some(branch) if branch.contains(':') => {
            return Err(Refused::because(format!(
                "gh pr list --head takes no OWNER:BRANCH, and was given {branch}"
            )));
        }
        Some(branch) => on(github, branch, words.flag("--state")?.unwrap_or("open"))?,
    };
    says(format!("[{}]", listed.join(",")))
}

fn open(github: &GitHub) -> Answer<Vec<String>> {
    let mut listed = Vec::new();
    for pull_request in github.pull_requests()? {
        if !pull_request.in_project()? || !pull_request.is_open()? || pull_request.is_held()? {
            continue;
        }
        let head = pull_request.head()?;
        listed.push(format!(
            r#"{{"number":{},"url":"{}","title":"{}","state":"OPEN","isDraft":{},"isCrossRepository":{},"headRepositoryOwner":{{"login":"{}"}},"headRefName":"{}","baseRefName":"{}","headRefOid":"{head}","mergeable":"{}","statusCheckRollup":{},"reviewDecision":"{}","reviews":{}}}"#,
            pull_request.number,
            pull_request.url()?,
            github.first_line(&pull_request.file("title"))?,
            pull_request.has("draft"),
            pull_request.is_from_a_fork(),
            pull_request.head_owner()?,
            pull_request.branch()?,
            pull_request.base()?,
            pull_request.mergeable()?,
            pull_request.checks(&head)?,
            pull_request.review_decision()?,
            pull_request.list("reviews")?,
        ));
    }
    Ok(listed)
}

fn on(github: &GitHub, branch: &str, wanted: &str) -> Answer<Vec<String>> {
    let mut newest_first = github.pull_requests()?;
    newest_first.sort_by_key(|pull_request| Reverse(pull_request.number.parse::<u64>().ok()));
    let mut listed = Vec::new();
    for pull_request in newest_first {
        if !pull_request.in_project()? {
            continue;
        }
        let is_wanted = match wanted {
            "open" => pull_request.is_open()?,
            "closed" => !pull_request.is_open()?,
            _ => true,
        };
        if pull_request.branch()? != branch || !is_wanted {
            continue;
        }
        listed.push(format!(
            r#"{{"number":{},"url":"{}","isDraft":{},"isCrossRepository":{},"headRepositoryOwner":{{"login":"{}"}},"state":"{}","baseRefName":"{}","headRefOid":"{}","mergeCommit":{},"createdAt":"{}","closedAt":{}}}"#,
            pull_request.number,
            pull_request.url()?,
            pull_request.has("draft"),
            pull_request.is_from_a_fork(),
            pull_request.head_owner()?,
            pull_request.text("state")?,
            pull_request.base()?,
            pull_request.head_once_merged()?,
            pull_request.merge()?,
            pull_request.created()?,
            pull_request.closed()?,
        ));
    }
    Ok(listed)
}

pub fn create(github: &GitHub, words: &Words) -> Answer {
    let head = words.flag("--head")?.unwrap_or_default();
    let (owner, branch) = match head.split_once(':') {
        Some((owner, branch)) => (Some(owner), branch),
        None => (None, head),
    };
    let tip = match owner {
        Some(owner) => github.fetched_from_fork(owner, branch)?,
        None => github.commit_at(&format!("refs/heads/{branch}"))?,
    };
    if tip.is_none() {
        return Err(Refused::because(format!(
            "pull request create failed: head branch {branch} does not exist"
        )));
    }
    let opened = github.pull_requests()?;
    for other in &opened {
        if !other.in_project()? {
            continue;
        }
        let has_the_same_head = match owner {
            Some(owner) => other.has("head_owner") && other.head_owner()? == owner,
            None => !other.is_from_a_fork(),
        };
        if other.branch()? == branch && other.is_open()? && has_the_same_head {
            return Err(Refused::because(format!(
                "a pull request for branch \"{branch}\" already exists"
            )));
        }
    }
    let made = PullRequest::new(github, &(opened.len() + 1).to_string());
    if made.is_there() {
        return Err(Refused::because(format!(
            "the fake gh would open pull request {} twice",
            made.number
        )));
    }
    github.makes_folder(&format!("pr/{}", made.number))?;
    if let Some(login) = &github.login {
        made.write("author", login)?;
    }
    made.write("branch", &format!("{branch}\n"))?;
    if let Some(owner) = owner {
        made.write("head_owner", &format!("{owner}\n"))?;
    }
    made.write("state", "OPEN\n")?;
    made.write("merge_commit", "")?;
    for (flag, file) in [("--body", "body"), ("--title", "title")] {
        let text = words.flag(flag)?.map(|text| format!("{text}\n"));
        made.write(file, &text.unwrap_or_default())?;
    }
    if let Some(base) = words.flag("--base")? {
        made.write("base", &format!("{base}\n"))?;
    }
    made.write("created", &format!("{}\n", github.now()?))?;
    if let Some(reviews) = github.bytes("reviews_on_opening")? {
        let reviews = String::from_utf8_lossy(&reviews);
        made.write("reviews", &reviews.replace("HEAD_OF_IT", &made.head()?))?;
    }
    if words.iter().any(|word| word == "--draft") {
        made.write("draft", "")?;
    }
    says(made.url()?)
}

pub fn edit(github: &GitHub, words: &Words) -> Answer {
    github.refuses_as_told_in("refuse_edit")?;
    let edited = named(github, words);
    for (flag, file) in [("--body", "body"), ("--title", "title"), ("--base", "base")] {
        let given = words.flag(flag)?.unwrap_or_default();
        let given = given.trim_end_matches('\n');
        if !given.is_empty() {
            edited.write(file, &format!("{given}\n"))?;
        }
    }
    Ok(())
}

pub fn comment(github: &GitHub, words: &Words) -> Answer {
    github.refuses_as_told_in("refuse_comment")?;
    let said = words.flag("--body")?.map(|text| format!("{text}\n"));
    github.append(
        &named(github, words).file("said"),
        &said.unwrap_or_default(),
    )
}

pub fn ready(github: &GitHub, words: &Words) -> Answer {
    github.refuses_as_told_in("refuse_ready")?;
    github.remove(&named(github, words).file("draft"))
}

pub fn view(github: &GitHub, words: &Words) -> Answer {
    let pull_request = named(github, words);
    let number = &pull_request.number;
    if !pull_request.is_there() {
        return Err(Refused::because(format!("no pull request {number}")));
    }
    let stale = pull_request.file("stale_head");
    let head = match github.text(&stale)? {
        Some(stale_head) => {
            github.remove(&stale)?;
            stale_head
        }
        None => pull_request.head()?,
    };
    says(format!(
        r#"{{"number":{number},"url":"{}","state":"{}","mergeCommit":{},"headRefOid":"{head}","mergeable":"{}","statusCheckRollup":{},"reviewDecision":"{}","reviewRequests":{},"reviews":{},"comments":{},"headRefName":"{}","createdAt":"{}","isDraft":{},"isCrossRepository":{},"headRepositoryOwner":{{"login":"{}"}},"id":"PR_wf_{number}","title":{},"body":{},"baseRefName":"{}","author":{{"login":"{}"}}}}"#,
        pull_request.url()?,
        pull_request.text("state")?,
        pull_request.merge()?,
        pull_request.mergeable()?,
        pull_request.checks(&head)?,
        pull_request.review_decision()?,
        pull_request.list("review_requests")?,
        pull_request.list("reviews")?,
        pull_request.list("comments")?,
        pull_request.branch()?,
        pull_request.created()?,
        pull_request.has("draft"),
        pull_request.is_from_a_fork(),
        pull_request.head_owner()?,
        quoted(&pull_request.text("title")?),
        quoted(&pull_request.text("body")?),
        pull_request.base()?,
        pull_request.author()?,
    ))
}

pub fn merge(github: &GitHub, words: &Words) -> Answer {
    let pull_request = PullRequest::new(github, words.get(0));
    let number = &pull_request.number;
    if !pull_request.is_open()? {
        return Err(Refused::because(format!(
            "pull request {number} is not open"
        )));
    }
    if pull_request.has("draft") {
        return Err(Refused::because(format!(
            "Pull request #{number} is still a draft"
        )));
    }
    let head = match github.text(&pull_request.file("stale_head"))? {
        Some(stale_head) => stale_head,
        None => pull_request.head()?,
    };
    let wanted = words.flag("--match-head-commit")?.unwrap_or_default();
    if !wanted.is_empty() && wanted != head {
        return Err(Refused::because(format!(
            "the head of pull request {number} moved"
        )));
    }
    github.refuses_as_told_in("refuse_merge")?;
    let undecided = github.text_or("undecided_merges", "0")?;
    let undecided: u32 = undecided.trim().parse().map_err(|error| {
        Refused::because(format!(
            "undecided_merges holds {undecided:?}, not a count: {error}"
        ))
    })?;
    if undecided > 0 {
        github.write("undecided_merges", &format!("{}\n", undecided - 1))?;
        pull_request.write("undecided", "")?;
        return Err(Refused::because(
            "GraphQL: Pull Request is not mergeable (mergePullRequest)",
        ));
    }
    if pull_request.mergeable()? == "CONFLICTING" {
        return Err(Refused::because(format!(
            "X Pull request #{number} is not mergeable: the merge commit cannot be cleanly created."
        )));
    }
    if !pull_request.is_reviewed_enough()? {
        return Err(Refused::because(format!(
            "X Pull request #{number} is not mergeable: the base branch policy prohibits the merge."
        )));
    }
    if github.has("queue_merge") {
        github.remove("queue_merge")?;
        return pull_request.write("queued", "queued\n");
    }
    let how = words
        .iter()
        .filter(|word| ["--squash", "--merge", "--rebase"].contains(word))
        .last();
    pull_request.merges(
        how.is_none_or(|how| how == "--squash"),
        words.flag("--body")?,
    )
}

pub fn close(github: &GitHub, words: &Words) -> Answer {
    github.refuses_as_told_in("refuse_close")?;
    let pull_request = named(github, words);
    pull_request.write("state", "CLOSED\n")?;
    pull_request.write("closed", &format!("{}\n", github.now()?))
}
