use std::path::Path;

use jiff::Timestamp;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::Error;
use crate::git::{Tool, failed_running};
use crate::issues::IssueRef;
use crate::pull_request::Gh;
use crate::words::VIEWER_FIELD;

const FOUND: &str = "/data/repository/issueOrPullRequest";
const GONE: &str = "GitHub has no issue or pull request of that number in the repository now";
const MOVED: &str = "it is in another repository now";
const NOT_THERE_YET: &str = "it did not exist yet";
const BODY_LOST: &str = "its body was edited since, and GitHub gives no whole earlier text";
const BY_ANOTHER_ACCOUNT: &str = "another account wrote its text or edited it last";
const TITLE_LOST: &str = "its title was changed more often than GitHub lists at once";

const TEXT_FIELDS: &str = "number title body createdAt repository{nameWithOwner} userContentEdits(first:100){pageInfo{hasNextPage} nodes{editedAt deletedAt diff editor{login __typename}}} timelineItems(itemTypes:[RENAMED_TITLE_EVENT],first:100){pageInfo{hasNextPage} nodes{... on RenamedTitleEvent{createdAt previousTitle}}}";
const PULL_REQUEST_FIELDS: &str = "closedAt headRefName mergeCommit{oid} closingIssuesReferences(first:100){nodes{number repository{nameWithOwner}}}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextAsOf {
    Stood(Stood),
    CannotBeKnown { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stood {
    pub title: String,
    pub body: String,
    pub pull_request: Option<PullRequestAsOf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestAsOf {
    pub was_open: bool,
    pub branch: String,
    pub merged_as: Option<String>,
    pub closes: Vec<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    number: u64,
    title: String,
    body: String,
    created_at: Timestamp,
    repository: Named,
    #[serde(deserialize_with = "Option::deserialize")]
    author: Option<Value>,
    #[serde(deserialize_with = "Option::deserialize")]
    editor: Option<Value>,
    #[serde(deserialize_with = "Option::deserialize")]
    last_edited_at: Option<Timestamp>,
    #[serde(deserialize_with = "Option::deserialize")]
    user_content_edits: Option<Page<Edit>>,
    timeline_items: Page<Renamed>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShownPullRequest {
    #[serde(deserialize_with = "Option::deserialize")]
    closed_at: Option<Timestamp>,
    head_ref_name: String,
    #[serde(deserialize_with = "Option::deserialize")]
    merge_commit: Option<Commit>,
    #[serde(deserialize_with = "Option::deserialize")]
    closing_issues_references: Option<Nodes<Closed>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Named {
    name_with_owner: String,
}

#[derive(Deserialize)]
struct Commit {
    oid: String,
}

#[derive(Deserialize)]
struct Closed {
    number: u64,
    repository: Named,
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page<T> {
    page_info: PageInfo,
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Edit {
    edited_at: Timestamp,
    #[serde(deserialize_with = "Option::deserialize")]
    deleted_at: Option<Timestamp>,
    #[serde(deserialize_with = "Option::deserialize")]
    diff: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    editor: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Renamed {
    created_at: Timestamp,
    previous_title: String,
}

struct Version<'a> {
    text: &'a str,
    editor: Option<&'a Value>,
    edited_at: Option<Timestamp>,
}

impl<T> Page<T> {
    fn whole(&self) -> Option<&[T]> {
        (!self.page_info.has_next_page).then_some(&self.nodes)
    }
}

impl Edit {
    fn whole_text(&self) -> Option<&str> {
        self.diff.as_deref().filter(|_| self.deleted_at.is_none())
    }
}

impl Shown {
    fn title_at(&self, at: Timestamp) -> Option<&str> {
        let next = self
            .timeline_items
            .whole()?
            .iter()
            .filter(|renamed| renamed.created_at > at)
            .min_by_key(|renamed| renamed.created_at);
        Some(next.map_or(&self.title, |renamed| &renamed.previous_title))
    }

    fn body_at(&self, at: Timestamp) -> Option<Version<'_>> {
        if self.last_edited_at.is_none_or(|edited| edited <= at) {
            return Some(Version {
                text: &self.body,
                editor: self.editor.as_ref(),
                edited_at: self.last_edited_at,
            });
        }
        let edits = self.user_content_edits.as_ref()?.whole()?;
        let newest = edits.iter().max_by_key(|edit| edit.edited_at)?;
        if !is_the_same_text(newest.whole_text()?, &self.body) {
            return None;
        }
        let then = edits
            .iter()
            .filter(|edit| edit.edited_at <= at)
            .max_by_key(|edit| edit.edited_at)?;
        Some(Version {
            text: then.whole_text()?,
            editor: then.editor.as_ref(),
            edited_at: Some(then.edited_at),
        })
    }
}

fn is_the_same_text(one: &str, other: &str) -> bool {
    one.lines().eq(other.lines())
}

fn cannot_be_known(why: &str) -> TextAsOf {
    TextAsOf::CannotBeKnown {
        why: why.to_owned(),
    }
}

fn says_it_is_gone(answer: &Value) -> bool {
    let Some(errors) = answer["errors"].as_array() else {
        return answer.pointer(FOUND).is_some_and(Value::is_null);
    };
    !errors.is_empty()
        && errors.iter().all(|error| {
            error["type"] == "NOT_FOUND"
                && error["path"] == json!(["repository", "issueOrPullRequest"])
        })
}

impl Gh {
    pub fn text_as_of(
        &self,
        dir: &Path,
        issue: &IssueRef,
        at: Timestamp,
    ) -> Result<TextAsOf, Error> {
        let IssueRef { repo, number } = issue;
        let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
        let written = self.words_from.written_fields();
        let query = format!(
            "query=query TextAsOf($owner:String!,$name:String!,$number:Int!){{{VIEWER_FIELD} repository(owner:$owner,name:$name){{nameWithOwner issueOrPullRequest(number:$number){{__typename ... on Issue{{{TEXT_FIELDS} {written}}} ... on PullRequest{{{TEXT_FIELDS} {written} {PULL_REQUEST_FIELDS}}}}}}}}}"
        );
        let args = [
            "api",
            "graphql",
            "-f",
            &query,
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("name={name}"),
            "-F",
            &format!("number={number}"),
        ];
        let asking = self.asking_about("issue", [number]);
        let ran = asking.ran(dir, &args)?;
        let answer: Option<Value> = serde_json::from_str(&ran.stdout).ok();
        if answer.as_ref().is_some_and(says_it_is_gone) {
            return Ok(cannot_be_known(GONE));
        }
        if ran.code != Some(0) {
            return Err(failed_running(Tool::gh(&self.program), dir, &args, &ran).into());
        }
        let answer = answer.unwrap_or_default();
        let read = |error: serde_json::Error| Error::GhAnswer {
            asked: format!("the text of {} as of {at}", issue.key()),
            answer: self.answer_in_an_error(&ran.stdout),
            why: error.to_string(),
        };
        let found = answer.pointer(FOUND).unwrap_or(&Value::Null);
        let shown: Shown = of(found).map_err(read)?;
        let here = &answer["data"]["repository"]["nameWithOwner"];
        if shown.number != *number || *here != shown.repository.name_with_owner.as_str() {
            return Ok(cannot_be_known(MOVED));
        }
        if shown.created_at > at {
            return Ok(cannot_be_known(NOT_THERE_YET));
        }
        let Some(title) = shown.title_at(at) else {
            return Ok(cannot_be_known(TITLE_LOST));
        };
        let Some(body) = shown.body_at(at) else {
            return Ok(cannot_be_known(BODY_LOST));
        };
        let written = json!({
            "author": shown.author,
            "authorAssociation": found["authorAssociation"],
            "repository": found["repository"],
            "editor": body.editor,
            "lastEditedAt": body.edited_at,
        });
        let mut judge = asking.judge(dir, Some(repo), &answer["data"]["viewer"])?;
        if !judge.trusts(&written)? {
            return Ok(cannot_be_known(BY_ANOTHER_ACCOUNT));
        }
        let pull_request = (found["__typename"] == "PullRequest")
            .then(|| of::<ShownPullRequest>(found))
            .transpose()
            .map_err(read)?
            .map(|shown| shown.standing_at(at, here));
        Ok(TextAsOf::Stood(Stood {
            title: title.to_owned(),
            body: body.text.to_owned(),
            pull_request,
        }))
    }
}

fn of<T: DeserializeOwned>(found: &Value) -> serde_json::Result<T> {
    T::deserialize(found)
}

impl ShownPullRequest {
    fn standing_at(self, at: Timestamp, repository: &Value) -> PullRequestAsOf {
        PullRequestAsOf {
            was_open: self.closed_at.is_none_or(|closed| closed > at),
            branch: self.head_ref_name,
            merged_as: self.merge_commit.map(|commit| commit.oid),
            closes: self
                .closing_issues_references
                .into_iter()
                .flat_map(|closed| closed.nodes)
                .filter(|closed| *repository == closed.repository.name_with_owner.as_str())
                .map(|closed| closed.number)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAKE: &str = "2026-06-01T00:00:00Z";
    const BEFORE: &str = "2026-05-01T00:00:00Z";
    const AFTER: &str = "2026-07-01T00:00:00Z";

    fn account(login: &str) -> Value {
        json!({"login": login, "__typename": "User"})
    }

    fn read(words_from: crate::WordsFrom, found: &Value) -> TextAsOf {
        let dir = tempfile::tempdir().unwrap();
        let answer = json!({"data": {"viewer": account("keeper"), "repository": {
            "nameWithOwner": "o/r",
            "issueOrPullRequest": found,
        }}});
        std::fs::write(dir.path().join("answer"), answer.to_string()).unwrap();
        let program = dir.path().join("gh");
        os::write_program(&program, "#!/bin/sh\ncat answer\n").unwrap();
        let gh = Gh {
            program,
            words_from,
            ..Gh::on(crate::VirtualClock::new(TAKE.parse().unwrap()))
        };
        let issue = IssueRef {
            repo: String::from("o/r"),
            number: 12,
        };
        gh.text_as_of(dir.path(), &issue, TAKE.parse().unwrap())
            .unwrap()
    }

    fn edited_after_the_take(editor_before: &str, editor_after: &str) -> Value {
        json!({
            "__typename": "Issue",
            "number": 12,
            "title": "Greet",
            "body": "later",
            "createdAt": BEFORE,
            "repository": {"nameWithOwner": "o/r"},
            "author": account("keeper"),
            "editor": account(editor_after),
            "lastEditedAt": AFTER,
            "userContentEdits": {"pageInfo": {"hasNextPage": false}, "nodes": [
                {"editedAt": AFTER, "deletedAt": null, "diff": "later", "editor": account(editor_after)},
                {"editedAt": BEFORE, "deletedAt": null, "diff": "earlier", "editor": account(editor_before)},
            ]},
            "timelineItems": {"pageInfo": {"hasNextPage": false}, "nodes": []},
        })
    }

    fn body(read: TextAsOf) -> Result<String, String> {
        match read {
            TextAsOf::Stood(stood) => Ok(stood.body),
            TextAsOf::CannotBeKnown { why } => Err(why),
        }
    }

    #[test]
    fn the_account_that_wrote_the_earlier_text_is_judged_and_not_the_later_editor() {
        let trusts_keeper = crate::WordsFrom::SignedInAccount;
        let read = |before, after| body(read(trusts_keeper, &edited_after_the_take(before, after)));
        assert_eq!(read("keeper", "stranger"), Ok(String::from("earlier")));
        assert_eq!(
            read("stranger", "keeper"),
            Err(BY_ANOTHER_ACCOUNT.to_owned())
        );
    }

    #[test]
    fn a_history_that_is_cut_short_or_a_removed_revision_gives_no_text() {
        let whole = edited_after_the_take("keeper", "keeper");
        let mut cut_short = whole.clone();
        cut_short["userContentEdits"]["pageInfo"]["hasNextPage"] = json!(true);
        let mut removed = whole.clone();
        removed["userContentEdits"]["nodes"][1]["deletedAt"] = json!(AFTER);
        let mut without_the_first = whole;
        without_the_first["userContentEdits"]["nodes"]
            .as_array_mut()
            .unwrap()
            .pop();
        for lost in [cut_short, removed, without_the_first] {
            let read = body(read(crate::WordsFrom::Everyone, &lost));
            assert_eq!(read, Err(BODY_LOST.to_owned()), "{lost}");
        }
    }

    #[test]
    fn an_issue_moved_to_another_repository_is_not_taken_for_the_one_named() {
        let mut moved = edited_after_the_take("keeper", "keeper");
        moved["repository"]["nameWithOwner"] = json!("o/elsewhere");
        let read = body(read(crate::WordsFrom::Everyone, &moved));
        assert_eq!(read, Err(MOVED.to_owned()));
    }
}
