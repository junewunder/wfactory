use std::path::Path;

use serde::Deserialize;

use crate::{Error, Gh};

const COMMENTS: &str = "query=query OwnIssueComments($owner:String!,$name:String!,$number:Int!,$endCursor:String){repository(owner:$owner,name:$name){issue(number:$number){comments(first:100,after:$endCursor){nodes{fullDatabaseId body viewerDidAuthor} pageInfo{hasNextPage endCursor}}}}}";

#[derive(Deserialize)]
struct Page {
    data: Data,
    #[serde(default)]
    errors: Vec<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct Data {
    repository: Repository,
}

#[derive(Deserialize)]
struct Repository {
    #[serde(deserialize_with = "Option::deserialize")]
    issue: Option<Issue>,
}

#[derive(Deserialize)]
struct Issue {
    comments: Comments,
}

#[derive(Deserialize)]
struct Comments {
    nodes: Vec<Comment>,
    #[serde(rename = "pageInfo")]
    page_info: PageInfo,
}

#[derive(Deserialize)]
struct PageInfo {
    #[serde(rename = "hasNextPage")]
    has_next_page: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub full_database_id: String,
    pub body: String,
    viewer_did_author: bool,
}

pub fn own_comments(gh: &Gh, root: &Path, repo: &str, issue: u64) -> Result<Vec<Comment>, Error> {
    let missing = || Error::NoSuchIssue {
        repo: repo.to_owned(),
        issue,
    };
    let invalid = |why: &str| Error::Unanswered {
        asked: format!("comments on {repo}#{issue}"),
        why: why.to_owned(),
    };
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| invalid("expected owner/name"))?;
    let answer = gh.run(
        root,
        &[
            "api",
            "graphql",
            "--paginate",
            "-f",
            COMMENTS,
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("name={name}"),
            "-F",
            &format!("number={issue}"),
        ],
    );
    let answer = match answer {
        Err(error) if error.no_such_issue() => return Err(missing()),
        answer => answer?,
    };
    let mut own = Vec::new();
    let mut more = true;
    for page in serde_json::Deserializer::from_str(&answer).into_iter::<Page>() {
        let page = page.map_err(|error| invalid(&error.to_string()))?;
        if !page.errors.is_empty() {
            return Err(invalid("GitHub returned errors while listing comments"));
        }
        let comments = page.data.repository.issue.ok_or_else(missing)?.comments;
        more = comments.page_info.has_next_page;
        own.extend(
            comments
                .nodes
                .into_iter()
                .filter(|comment| comment.viewer_did_author),
        );
    }
    if more {
        return Err(invalid("gh did not return all the pages of comments"));
    }
    Ok(own)
}
