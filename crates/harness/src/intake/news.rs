use serde::Serialize;
use wf::Answer;

use super::Assignment;
use super::assignment::{Comment, LinkedIssue};
use super::voice::Voice;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "change",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Change<'a> {
    TitleChanged {
        earlier: &'a str,
        now: &'a str,
    },
    BodyChanged {
        earlier: &'a str,
        now: &'a str,
        voice: Option<Voice>,
    },
    LabelAdded {
        label: &'a str,
    },
    LabelRemoved {
        label: &'a str,
    },
    BlockerAdded {
        blocker: &'a LinkedIssue,
    },
    BlockerStateChanged {
        earlier_state: &'a str,
        blocker: &'a LinkedIssue,
    },
    BlockerRemoved {
        earlier: &'a LinkedIssue,
    },
    BlockerRemovedOrLeftOut {
        earlier: &'a LinkedIssue,
    },
    CommentAdded {
        comment: &'a Comment,
    },
    CommentEdited {
        earlier_body: &'a str,
        comment: &'a Comment,
    },
    CommentDeleted {
        earlier: &'a Comment,
    },
    CommentDeletedOrLeftOut {
        earlier: &'a Comment,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct News<'a> {
    #[serde(skip_serializing_if = "<[Answer]>::is_empty")]
    answers: &'a [Answer],
    #[serde(skip_serializing_if = "<[Change]>::is_empty")]
    changed_since_first_gathered: &'a [Change<'a>],
}

pub fn changes<'a>(
    earlier: &'a Assignment,
    later: &'a Assignment,
) -> Result<Vec<Change<'a>>, String> {
    if earlier.url != later.url {
        return Err(format!(
            "the earlier record is of {} and the later one of {}: compare two gatherings of one issue",
            earlier.url, later.url
        ));
    }
    let mut changes = Vec::new();
    if earlier.title != later.title {
        changes.push(Change::TitleChanged {
            earlier: &earlier.title,
            now: &later.title,
        });
    }
    if earlier.body != later.body {
        changes.push(Change::BodyChanged {
            earlier: &earlier.body,
            now: &later.body,
            voice: later.body_voice,
        });
    }
    changes.extend(label_changes(&earlier.labels, &later.labels));
    changes.extend(blocker_changes(earlier, later));
    changes.extend(comment_changes(earlier, later));
    Ok(changes)
}

pub fn render(changes: &[Change<'_>], answers: &[Answer]) -> Result<Option<String>, String> {
    if changes.is_empty() && answers.is_empty() {
        return Ok(None);
    }
    serde_json::to_string(&News {
        answers,
        changed_since_first_gathered: changes,
    })
    .map(Some)
    .map_err(|error| error.to_string())
}

fn label_changes<'a>(
    earlier: &'a [String],
    later: &'a [String],
) -> impl Iterator<Item = Change<'a>> {
    let added = later
        .iter()
        .filter(|label| !earlier.contains(label))
        .map(|label| Change::LabelAdded { label });
    let removed = earlier
        .iter()
        .filter(|label| !later.contains(label))
        .map(|label| Change::LabelRemoved { label });
    added.chain(removed)
}

fn blocker_changes<'a>(
    earlier: &'a Assignment,
    later: &'a Assignment,
) -> impl Iterator<Item = Change<'a>> {
    let (before, now) = (&earlier.blocked_by.nodes, &later.blocked_by.nodes);
    let some_left_out = later.linked_issues_left_out > 0;
    let present = now.iter().filter_map(|blocker| {
        match before.iter().find(|known| known.url == blocker.url) {
            None => Some(Change::BlockerAdded { blocker }),
            Some(known) if known.state != blocker.state => Some(Change::BlockerStateChanged {
                earlier_state: &known.state,
                blocker,
            }),
            Some(_) => None,
        }
    });
    let gone = before
        .iter()
        .filter(|known| now.iter().all(|blocker| blocker.url != known.url))
        .map(move |earlier| {
            if some_left_out {
                Change::BlockerRemovedOrLeftOut { earlier }
            } else {
                Change::BlockerRemoved { earlier }
            }
        });
    present.chain(gone)
}

fn comment_changes<'a>(
    earlier: &'a Assignment,
    later: &'a Assignment,
) -> impl Iterator<Item = Change<'a>> {
    let (before, now) = (&earlier.comments, &later.comments);
    let some_left_out = later.comments_left_out > 0;
    let present = now.iter().filter_map(|comment| {
        match before.iter().find(|known| known.url == comment.url) {
            None => Some(Change::CommentAdded { comment }),
            Some(known) if known.body != comment.body => Some(Change::CommentEdited {
                earlier_body: &known.body,
                comment,
            }),
            Some(_) => None,
        }
    });
    let gone = before
        .iter()
        .filter(|known| now.iter().all(|comment| comment.url != known.url))
        .map(move |earlier| {
            if some_left_out {
                Change::CommentDeletedOrLeftOut { earlier }
            } else {
                Change::CommentDeleted { earlier }
            }
        });
    present.chain(gone)
}

#[cfg(test)]
mod tests;
