use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::Path;

use jiff::Timestamp;
use lane::issue_comments::{Comment, all_comments, short_threads};
use lane::{Gh, IssueRef, Roles};
use secrets::Secrets;
use store::Store;
use tracker::{Question, QuestionChange, Resolution, Tracker};

use super::Factory;
use crate::hand::Hand;
use crate::status::NeedsTheOwner;

const ALREADY_SETTLED: &str = "the question is already settled and the first decision stands";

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
    let mut repos = BTreeMap::<String, BTreeMap<u64, Vec<_>>>::new();
    for change in changes {
        let Some(issue) = issue_of(store, &change.question)? else {
            continue;
        };
        if let Ok(text) = public_question(&change.question, &secrets) {
            repos
                .entry(issue.repo)
                .or_default()
                .entry(issue.number)
                .or_default()
                .push((change, text));
        }
    }
    for (repo, issues) in repos {
        let numbers: Vec<_> = issues.keys().copied().collect();
        let mut threads = short_threads(gh, root, &repo, &numbers);
        for (number, questions) in issues {
            let issue = IssueRef {
                repo: repo.clone(),
                number,
            };
            let comments = threads
                .remove(&number)
                .map_or_else(|| all_comments(gh, root, &repo, number), Ok);
            let thread = Thread {
                gh,
                root,
                issue: &issue,
                secrets: &secrets,
                now,
            };
            for (mut change, text) in questions {
                let question = &change.question;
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
                let written = comments
                    .as_ref()
                    .map(|comments| thread.reflect(store, &mut change, &text, comments, approver));
                let error = match &written {
                    Ok(Ok(())) => continue,
                    Ok(Err(error)) => error,
                    Err(error) => *error,
                };
                if change.settled_by.is_some()
                    && let Some(status) = permanent_refusal(error)
                {
                    tracing::warn!(name: "question.comment_unavailable", status, "question.comment_unavailable");
                    continue;
                }
                retry.push(change.question.id);
                failed.get_or_insert_with(|| {
                    anyhow::anyhow!(
                        "cannot update {} on {}: {error}",
                        change.question.reference(),
                        issue.key()
                    )
                });
            }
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
        lane::Error::DraftKept {
            lookup_failed: false,
            ..
        } => Some("no write access"),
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

struct Thread<'a> {
    gh: &'a Gh,
    root: &'a Path,
    issue: &'a IssueRef,
    secrets: &'a Secrets,
    now: Timestamp,
}

fn instructions(question: &Question, command: &str) -> String {
    if question.options.is_empty() {
        format!(
            "Reply on the first line, replacing the brackets and their contents with your answer.\n\n    {command} [your answer]"
        )
    } else {
        let choices = question
            .options
            .iter()
            .map(|option| format!("    {command} {}", option.key))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "Copy one line to the start of your reply. Add an optional note below it.\n\n{choices}"
        )
    }
}

fn parse<'a>(
    question: &Question,
    command: &str,
    body: &'a str,
) -> Result<(Option<&'a str>, &'a str), &'static str> {
    let Some(rest) = body
        .strip_prefix(command)
        .and_then(|rest| rest.strip_prefix(' '))
    else {
        return Err("start the first line with the command shown above");
    };
    let (first, more) = rest.split_once('\n').unwrap_or((rest, ""));
    let first = first.trim();
    if question.options.is_empty() {
        if first.is_empty() || first == "[your answer]" {
            return Err("give your answer on the first line");
        }
        return Ok((None, rest.trim()));
    }
    if question.option(first).is_none() {
        return Err("use one of the option keys above and put any note on the next line");
    }
    let note = more.trim();
    Ok((Some(first), if note.is_empty() { first } else { note }))
}

impl Thread<'_> {
    fn replies(
        &self,
        store: &mut Store,
        change: &mut QuestionChange,
        id: &str,
        command: &str,
        replies: &[Comment],
    ) -> Result<String, lane::Error> {
        let roles = Roles::new(self.gh, self.root, &self.issue.repo);
        let accepted = match &change.question.resolution {
            Some(Resolution::Answered {
                github: Some(source),
                ..
            }) => replies.iter().position(|reply| reply.url == source.url),
            _ => None,
        };
        let mut feedback = String::new();
        for (index, reply) in replies.iter().enumerate() {
            if accepted == Some(index)
                || !reply
                    .body
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                    .any(|word| word == id)
            {
                continue;
            }
            let number = self.comment_id(reply)?;
            let _span = tracing::info_span!("question_reply", comment = number).entered();
            let why = if change.settled_by.is_some() && accepted.is_none_or(|at| index > at) {
                ALREADY_SETTLED
            } else if let Some(why) = self.consider(store, change, command, reply, &roles)? {
                why
            } else {
                continue;
            };
            feedback.push_str(&format!(
                "\n- [Reply {number}](#issuecomment-{number}) did not count because {why}."
            ));
        }
        Ok(feedback)
    }

    fn consider(
        &self,
        store: &mut Store,
        change: &mut QuestionChange,
        command: &str,
        reply: &Comment,
        roles: &Roles<'_>,
    ) -> Result<Option<&'static str>, lane::Error> {
        let (key, note) = match parse(&change.question, command, &reply.body) {
            Ok(answer) => answer,
            Err(why) => return Ok(Some(why)),
        };
        let source = match reply.approver(roles)? {
            Ok(source) => source,
            Err(why) => return Ok(Some(why)),
        };
        if change.settled_by.is_some() {
            return Ok(Some(ALREADY_SETTLED));
        }
        match Tracker::new(store).answer_from_github(
            change.question.id,
            key,
            note,
            &source,
            self.now,
        ) {
            Ok(settled) => {
                change.question = settled.question;
                change.settled_by = Some(source.login);
                Ok(None)
            }
            Err(tracker::Error::AlreadyResolved { .. }) => Ok(Some(ALREADY_SETTLED)),
            Err(error) => Err(error.into()),
        }
    }

    fn comment_id(&self, comment: &Comment) -> Result<u64, lane::Error> {
        comment
            .full_database_id
            .parse()
            .map_err(|_| lane::Error::Unanswered {
                asked: format!("comments on {}", self.issue.key()),
                why: "expected a numeric GitHub comment id".to_owned(),
            })
    }

    fn reflect(
        &self,
        store: &mut Store,
        change: &mut QuestionChange,
        text: &str,
        comments: &[Comment],
        approver: Option<&str>,
    ) -> Result<(), lane::Error> {
        let repo = &self.issue.repo;
        let question = &change.question;
        let marker = format!("<!-- wf question {}:{} -->", store.id(), question.id.0);
        let id = format!(
            "q-{}-{}",
            &store.id().simple().to_string()[20..],
            question.id.0
        );
        let command = format!("wf answer {id}");
        let recipient = approver.filter(|login| {
            !login.is_empty()
                && *login != "unknown"
                && login
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                && private(login, self.secrets).is_none()
        });
        let mention = recipient
            .map(|login| format!("@{login}\n\n"))
            .unwrap_or_default();
        let mut body = format!(
            "{marker}\n\n### Question\n\n{mention}{}\n\n{}",
            quote(text),
            instructions(question, &command)
        );
        let question_id = question.id;
        let remember = |store: &mut Store, viewer: &str| -> Result<(), lane::Error> {
            if let Some(login) = recipient {
                tracker::record_question_recipient(store, question_id, login, viewer, self.now)?;
            }
            Ok(())
        };
        let mut following = comments.iter();
        let found = following.find(|comment| {
            comment.viewer_did_author && comment.body.lines().next() == Some(&marker)
        });
        let (method, path) = match found {
            None if change.settled_by.is_none() => (
                "POST",
                format!("repos/{repo}/issues/{}/comments", self.issue.number),
            ),
            None => return Ok(()),
            Some(comment) => {
                let number = self.comment_id(comment)?;
                let feedback = self.replies(store, change, &id, &command, following.as_slice())?;
                if let Some(actor) = &change.settled_by {
                    let decision = quote(&settlement(&change.question, actor, self.secrets));
                    body.push_str(&format!("\n\n### Resolution\n\n{decision}\n\nThe first decision stands. Later replies cannot change it."));
                }
                if !feedback.is_empty() {
                    body.push('\n');
                    body.push_str(&feedback);
                }
                if comment.body.replace("\r\n", "\n").trim_end() == body.trim_end() {
                    if let Some(viewer) = comment.viewer_login() {
                        remember(store, &viewer)?;
                    }
                    return Ok(());
                }
                ("PATCH", format!("repos/{repo}/issues/comments/{number}"))
            }
        };
        let viewer = lane::issue_comments::Filing::Automatic.authorize(
            self.gh,
            self.root,
            repo,
            store.state_dir(),
            &serde_json::json!({"method":method, "path":path, "body":body}),
        )?;
        self.gh.run(
            self.root,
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
        remember(store, &viewer.login)
    }
}

#[cfg(test)]
mod tests;
