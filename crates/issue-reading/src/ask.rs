use std::path::Path;

use lane::{Gh, IssueRef, ToolError};

use crate::answer::{LinkedIssue, Part};
use crate::seen::{ParentAnswer, Seen};

pub const RAW_FIELDS: &str =
    "id,number,title,body,state,url,labels,comments,parent,subIssues,blockedBy,blocking";
const FIELDS_WITHOUT_LINKS: &str = "id,number,title,body,state,url,labels,comments";
pub const PARENT_FIELDS: &str = "id,title,body,url";
pub const ASSOCIATION_QUERY: &str =
    "query=query CommentAssociation($id:ID!){node(id:$id){... on Comment{authorAssociation}}}";

fn view(gh: &Gh, root: &Path, at: &IssueRef, fields: &str) -> Result<String, ToolError> {
    let number = at.number.to_string();
    gh.run(
        root,
        &[
            "issue", "view", &number, "--repo", &at.repo, "--json", fields,
        ],
    )
}

pub fn seen(gh: &Gh, root: &Path, at: &IssueRef) -> Result<Seen, String> {
    let answer = view(gh, root, at, RAW_FIELDS).map_err(|error| error.to_string())?;
    judged(gh, root, at, &answer)
}

pub fn seen_even_without_its_links(gh: &Gh, root: &Path, at: &IssueRef) -> Result<Seen, String> {
    let refused = match view(gh, root, at, RAW_FIELDS) {
        Ok(answer) => return judged(gh, root, at, &answer),
        Err(error) if error.says_nothing_about_the_work() => return Err(error.to_string()),
        Err(ToolError::Failed { stderr, .. }) => stderr,
        Err(error) => return Err(error.to_string()),
    };
    let answer = view(gh, root, at, FIELDS_WITHOUT_LINKS).map_err(|error| error.to_string())?;
    let mut seen = judged(gh, root, at, &answer)?;
    seen.answer.parent = Part::Unread(refused.clone());
    for list in [
        &mut seen.answer.sub_issues,
        &mut seen.answer.blocked_by,
        &mut seen.answer.blocking,
    ] {
        *list = Part::Unread(refused.clone());
    }
    Ok(seen)
}

fn judged(gh: &Gh, root: &Path, at: &IssueRef, answer: &str) -> Result<Seen, String> {
    let asking = gh.asking_about("issue", [at.number]);
    Seen::from_answers(
        answer,
        |parent| read_parent(gh, root, parent),
        |ids| asking.trusted(root, ids).map_err(|error| error.to_string()),
        |id| {
            let id = format!("id={id}");
            let args = ["api", "graphql", "-f", ASSOCIATION_QUERY, "-f", &id];
            asking.run(root, &args).map_err(|error| error.to_string())
        },
    )
}

fn read_parent(gh: &Gh, root: &Path, parent: &LinkedIssue) -> Result<ParentAnswer, String> {
    match gh.run(
        root,
        &["issue", "view", &parent.url, "--json", PARENT_FIELDS],
    ) {
        Ok(answer) => Ok(ParentAnswer::Answered(answer)),
        Err(refused) if refused.says_nothing_about_the_work() => Err(refused.to_string()),
        Err(error) => Ok(ParentAnswer::Unread {
            why: error.to_string(),
        }),
    }
}
