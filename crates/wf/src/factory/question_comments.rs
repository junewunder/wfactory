use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;

use jiff::Timestamp;
use lane::{Gh, IssueRef};
use secrets::Secrets;
use store::Store;
use tracker::{Question, QuestionChange, Resolution, Tracker};

use super::Factory;
use crate::hand::Hand;
use crate::status::NeedsTheOwner;

pub(super) const NAME: &str = "question-comments";

impl Factory {
    pub(super) fn posts_questions(&self) -> bool {
        self.scheduled.iter().any(|function| function.name == NAME)
    }
}

pub(super) fn post(hand: &mut Hand<'_>) -> Result<(), String> {
    let root = hand.root().map_err(|error| error.to_string())?.to_owned();
    let now = hand.now();
    round(hand.store, &root, &hand.gh.impatient(), now).map_err(|error| format!("{error:#}"))
}

fn round(store: &mut Store, root: &Path, gh: &Gh, now: Timestamp) -> anyhow::Result<()> {
    let lock = File::create(store.state_dir().join("question-comments.lock"))?;
    lock.lock()?;
    let (through, changes) = tracker::question_changes(store, now)?;
    let secrets = secrets_for(
        store,
        Some(root),
        changes.iter().map(|change| &change.question),
    );
    let mut failed = None;
    let mut retry = Vec::new();
    for change in changes {
        let Some(issue) = issue_of(store, &change.question)? else {
            continue;
        };
        let question = &change.question;
        let marker = format!("<!-- wf question {}:{} -->", store.id(), question.id.0);
        let _span = tracing::info_span!(
            "question_comment",
            question = question.id.0,
            unit = question.asked_by.map(|by| by.unit.0),
            repo = issue.repo,
            issue = issue.number
        )
        .entered();
        let people = match question.asked_by {
            Some(by) => tracker::issue_people_at(store.sql()?, by.unit, Some(by.attempt))?,
            None => None,
        };
        let approver = people.as_ref().map(|people| people.approved_by.as_str());
        if let Err(error) = reflect(gh, root, &issue, &marker, &change, &secrets, approver) {
            if change.settled_by.is_some()
                && let Some(status) = permanent_refusal(&error)
            {
                tracing::warn!(name: "question.comment_unavailable", status, "question.comment_unavailable");
                continue;
            }
            retry.push(question.id);
            failed.get_or_insert(anyhow::Error::new(error).context(format!(
                "cannot update {} on {}",
                question.reference(),
                issue.key()
            )));
        }
    }
    tracker::record_question_comments(store, through, &retry)?;
    if let Some(error) = failed {
        return Err(error);
    }
    Ok(())
}

fn permanent_refusal(error: &lane::Error) -> Option<&'static str> {
    match error {
        lane::Error::NoSuchIssue { .. } => Some("issue missing"),
        lane::Error::Tool(lane::ToolError::Failed { stderr, .. })
            if stderr.contains("HTTP 422") && stderr.to_ascii_lowercase().contains("locked") =>
        {
            Some("locked")
        }
        lane::Error::Tool(lane::ToolError::Failed { stderr, .. }) => {
            ["HTTP 403", "HTTP 404", "HTTP 410", "HTTP 423"]
                .into_iter()
                .find(|status| stderr.contains(status))
        }
        _ => None,
    }
}

fn issue_of(store: &mut Store, question: &Question) -> anyhow::Result<Option<IssueRef>> {
    let Some(by) = question.asked_by else {
        return Ok(None);
    };
    let issue = match tracker::fence_of(store.sql()?, by.unit)? {
        Some(fence) => Some(IssueRef {
            repo: fence.repo,
            number: fence.issue,
        }),
        None => Tracker::new(store)
            .show(by.unit)?
            .0
            .key
            .as_deref()
            .and_then(lane::issue_of_key),
    };
    Ok(issue.filter(valid_issue))
}

fn valid_issue(issue: &IssueRef) -> bool {
    let Some((owner, name)) = issue.repo.split_once('/') else {
        return false;
    };
    let valid = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    valid(owner) && valid(name) && issue.number > 0
}

fn secrets_for<'a>(
    store: &Store,
    root: Option<&Path>,
    questions: impl Iterator<Item = &'a Question>,
) -> Secrets {
    let trees: BTreeSet<_> = questions
        .filter_map(|question| question.asked_by)
        .map(|by| lane::work_tree(store.state_dir(), by.unit, by.attempt))
        .collect();
    if trees.is_empty() {
        return Secrets::default();
    }
    let existing = trees
        .iter()
        .filter(|tree| tree.is_dir())
        .map(|tree| tree.as_path());
    lane::secrets_near(root.into_iter().chain(existing))
}

pub(super) fn explain_local(
    store: &mut Store,
    root: Option<&Path>,
    needs: &mut NeedsTheOwner,
) -> anyhow::Result<()> {
    let secrets = secrets_for(store, root, needs.questions.iter().map(|line| &line.full));
    for line in &mut needs.questions {
        if let Err(why) = public_question(&line.full, &secrets)
            && issue_of(store, &line.full)?.is_some()
        {
            line.kept_local = Some(why);
        }
    }
    Ok(())
}

fn private(text: &str, secrets: &Secrets) -> Option<&'static str> {
    let normalized = text.replace('\\', "/").to_ascii_lowercase();
    let home = std::env::var("HOME").ok();
    if lane::holds_home_path_in_question(text, home.as_deref())
        || ["$home/", "${home}/"]
            .iter()
            .any(|path| normalized.contains(path))
        || normalized.split('~').skip(1).any(|rest| {
            rest.split_once('/').is_some_and(|(user, _)| {
                user.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
        })
    {
        Some("contains a home directory path")
    } else if secrets.hide(text) != text {
        Some("contains a token or another secret")
    } else {
        None
    }
}

fn public_question(question: &Question, secrets: &Secrets) -> Result<String, &'static str> {
    let mut text = question.title.clone();
    if !question.detail.is_empty() {
        text.push_str(&format!("\n\n{}", question.detail));
    }
    for option in &question.options {
        text.push_str(&format!(
            "\n\n{} — {}\n{}",
            option.key, option.label, option.changes
        ));
    }
    if let Some(default) = &question.default {
        text.push_str(&format!("\n\nDefault: {default}"));
    }
    if let Some(why) = private(&text, secrets).or_else(|| {
        question
            .name
            .as_deref()
            .and_then(|name| private(name, secrets))
    }) {
        return Err(why);
    }
    Ok(text)
}

fn quote(text: &str) -> String {
    text.replace('@', "@\u{200b}")
        .replace('<', "<\u{200b}")
        .replace('\r', "\n")
        .split('\n')
        .map(|line| format!("    {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn settlement(question: &Question, actor: &str, secrets: &Secrets) -> String {
    let actor = if private(actor, secrets).is_none() {
        actor
    } else {
        "(name kept local)"
    };
    let Some(resolution) = &question.resolution else {
        return String::new();
    };
    let (action, key, note) = match resolution {
        Resolution::Answered { chosen, note, .. } => ("Answered", chosen.as_deref(), note),
        Resolution::Withdrawn { note, .. } => ("Withdrawn", None, note),
        Resolution::Defaulted { chosen, note, .. } => {
            ("Default taken", Some(chosen.as_str()), note)
        }
    };
    let choice = key.map(|key| format!(" — {key}")).unwrap_or_default();
    let note = if private(note, secrets).is_none() {
        note
    } else {
        "(note kept local)"
    };
    format!("{action} by {actor}{choice}\n{note}")
}

fn reflect(
    gh: &Gh,
    root: &Path,
    issue: &IssueRef,
    marker: &str,
    change: &QuestionChange,
    secrets: &Secrets,
    approver: Option<&str>,
) -> Result<(), lane::Error> {
    let question = &change.question;
    let Ok(text) = public_question(question, secrets) else {
        return Ok(());
    };
    let repo = &issue.repo;
    let comments = lane::issue_comments::own_comments(gh, root, repo, issue.number)?;
    let found = comments
        .iter()
        .find(|comment| comment.body.lines().next() == Some(marker));
    let mention = approver
        .filter(|login| {
            !login.is_empty()
                && *login != "unknown"
                && login
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                && private(login, secrets).is_none()
        })
        .map(|login| format!("@{login}\n\n"))
        .unwrap_or_default();
    let mut body = format!("{marker}\n\n### Question\n\n{mention}{}", quote(&text));
    let (method, path) = match (found, change.settled_by.as_deref()) {
        (None, None) => (
            "POST",
            format!("repos/{repo}/issues/{}/comments", issue.number),
        ),
        (Some(comment), Some(actor)) => {
            let id: u64 =
                comment
                    .full_database_id
                    .parse()
                    .map_err(|_| lane::Error::Unanswered {
                        asked: format!("comments on {}", issue.key()),
                        why: "expected a numeric GitHub comment id".to_owned(),
                    })?;
            body.push_str(&format!(
                "\n\n### Resolution\n\n{}",
                quote(&settlement(question, actor, secrets))
            ));
            if comment.body.replace("\r\n", "\n").trim_end() == body.trim_end() {
                return Ok(());
            }
            ("PATCH", format!("repos/{repo}/issues/comments/{id}"))
        }
        _ => return Ok(()),
    };
    gh.run(
        root,
        &[
            "api",
            "--silent",
            "-X",
            method,
            &path,
            "-f",
            &format!("body={body}"),
        ],
    )?;
    tracing::info!(name: "question.comment_written", method, path, "question.comment_written");
    Ok(())
}

#[cfg(test)]
mod tests;
