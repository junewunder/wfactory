use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::words::{Account, WRITTEN_FIELDS};
use crate::{AccountRole, Error, Gh, Roles};

const ISSUES_PER_QUERY: usize = 10;

fn fields() -> String {
    format!(
        "nodes{{fullDatabaseId createdAt body viewerDidAuthor url {WRITTEN_FIELDS}}} pageInfo{{hasNextPage endCursor}}"
    )
}

#[derive(Deserialize)]
struct Page<T> {
    data: Data<T>,
    #[serde(default)]
    errors: Vec<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct Data<T> {
    repository: T,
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
    pub created_at: jiff::Timestamp,
    pub body: String,
    pub viewer_did_author: bool,
    pub url: String,
    #[serde(deserialize_with = "Option::deserialize")]
    author: Option<Account>,
    #[serde(deserialize_with = "Option::deserialize")]
    editor: Option<Account>,
    #[serde(deserialize_with = "Option::deserialize")]
    last_edited_at: Option<String>,
}

impl Comment {
    pub fn author_login(&self) -> Option<String> {
        self.author.as_ref().and_then(Account::name)
    }

    pub fn carries_factory_mark(&self) -> bool {
        crate::remarks_heard::is_written_by_wf(&self.body)
            || self.body.contains(crate::WFS_COMMENT_OPENS)
            || self.body.contains("<!-- written by wfactory unit ")
    }

    pub fn approver(
        &self,
        roles: &Roles<'_>,
    ) -> Result<Result<tracker::GithubReply, &'static str>, Error> {
        if self.carries_factory_mark() {
            return Ok(Err("the reply carries the factory's mark"));
        }
        self.checked_writer(|login| Ok(roles.of_now(login)?.may_approve()))
    }

    pub fn checked_writer(
        &self,
        mut may_approve: impl FnMut(&str) -> Result<bool, Error>,
    ) -> Result<Result<tracker::GithubReply, &'static str>, Error> {
        let Some(login) = self.author.clone().map(Account::login_to_ask_about) else {
            return Ok(Err("GitHub cannot identify the writer"));
        };
        if !may_approve(&login)? {
            return Ok(Err(
                "the writer has no confirmed permission to approve work",
            ));
        }
        if self.editor.is_some() || self.last_edited_at.is_some() {
            let Some(editor) = self.editor.clone().map(Account::login_to_ask_about) else {
                return Ok(Err("GitHub cannot identify the last editor"));
            };
            if !editor.eq_ignore_ascii_case(&login) && !may_approve(&editor)? {
                return Ok(Err(
                    "the last editor has no confirmed permission to approve work",
                ));
            }
        }
        Ok(Ok(tracker::GithubReply {
            login,
            url: self.url.clone(),
        }))
    }
}

type Batch = Page<BTreeMap<String, Option<Issue>>>;

pub fn short_threads(
    gh: &Gh,
    root: &Path,
    repo: &str,
    issues: &[u64],
) -> BTreeMap<u64, Vec<Comment>> {
    let mut threads = BTreeMap::new();
    let Some((owner, name)) = repo.split_once('/') else {
        return threads;
    };
    for batch in issues
        .chunks(ISSUES_PER_QUERY)
        .filter(|batch| batch.len() > 1)
    {
        let requested = batch
            .iter()
            .map(|number| {
                format!(
                    "i{number}:issue(number:{number}){{comments(first:100){{{}}}}}",
                    fields()
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let query = format!(
            "query=query QuestionComments($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{requested}}}}}"
        );
        let answer = gh.run(
            root,
            &[
                "api",
                "graphql",
                "-f",
                &query,
                "-f",
                &format!("owner={owner}"),
                "-f",
                &format!("name={name}"),
            ],
        );
        let Ok(answer) = answer else { continue };
        let Ok(mut page) = serde_json::from_str::<Batch>(&answer) else {
            continue;
        };
        if !page.errors.is_empty() {
            continue;
        }
        for &number in batch {
            if let Some(Some(issue)) = page.data.repository.remove(&format!("i{number}"))
                && !issue.comments.page_info.has_next_page
            {
                threads.insert(number, issue.comments.nodes);
            }
        }
    }
    threads
}

pub fn own_comments(gh: &Gh, root: &Path, repo: &str, issue: u64) -> Result<Vec<Comment>, Error> {
    let mut comments = all_comments(gh, root, repo, issue)?;
    comments.retain(|comment| comment.viewer_did_author);
    Ok(comments)
}

pub fn all_comments(gh: &Gh, root: &Path, repo: &str, issue: u64) -> Result<Vec<Comment>, Error> {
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
            &format!("query=query OwnIssueComments($owner:String!,$name:String!,$number:Int!,$endCursor:String){{repository(owner:$owner,name:$name){{issue(number:$number){{comments(first:100,after:$endCursor){{{}}}}}}}}}", fields()),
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
    let mut all = Vec::new();
    let mut more = true;
    for page in serde_json::Deserializer::from_str(&answer).into_iter::<Page<Repository>>() {
        let page = page.map_err(|error| invalid(&error.to_string()))?;
        if !page.errors.is_empty() {
            return Err(invalid("GitHub returned errors while listing comments"));
        }
        let comments = page.data.repository.issue.ok_or_else(missing)?.comments;
        more = comments.page_info.has_next_page;
        all.extend(comments.nodes);
    }
    if more {
        return Err(invalid("gh did not return all the pages of comments"));
    }
    Ok(all)
}

#[derive(Clone, Copy)]
pub enum Filing {
    Automatic,
    Command,
}

impl Filing {
    pub fn authorize(
        self,
        gh: &Gh,
        root: &Path,
        repo: &str,
        state_dir: &Path,
        draft: &impl serde::Serialize,
    ) -> Result<AccountRole, Error> {
        use std::io::{IsTerminal, Write};
        let terminal = matches!(self, Self::Command)
            && std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal();
        let (why, lookup_failed) = match Roles::new(gh, root, repo).signed_in(None) {
            Ok(role) if terminal && !role.login.is_empty() => {
                writeln!(
                    std::io::stderr().lock(),
                    "Writing to {repo} as @{}",
                    role.login
                )
                .map_err(|source| Error::Io {
                    what: "announce the signed-in account for",
                    path: root.to_owned(),
                    source,
                })?;
                return Ok(role);
            }
            Ok(role) if role.may_merge() => return Ok(role),
            Ok(role) => (role.why, false),
            Err(error) => (error.to_string(), true),
        };
        let path = keep_draft(state_dir, repo, draft).map_err(|source| Error::Io {
            what: "keep the draft under",
            path: state_dir.to_owned(),
            source,
        })?;
        tracing::warn!(name: "issue.kept_local", repo, path = %path.display(), why, "issue.kept_local");
        Err(Error::DraftKept {
            repo: repo.to_owned(),
            why,
            path,
            lookup_failed,
        })
    }
}

fn keep_draft(
    state_dir: &Path,
    repo: &str,
    draft: &impl serde::Serialize,
) -> std::io::Result<std::path::PathBuf> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    let dir = state_dir.join("drafts");
    std::fs::create_dir_all(&dir)?;
    let bytes = serde_json::to_vec_pretty(draft)?;
    let hash = Sha256::new()
        .chain_update(repo)
        .chain_update([0])
        .chain_update(&bytes)
        .finalize();
    let path = dir.join(format!("{hash:x}.json"));
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&bytes)?;
    file.persist(&path)?;
    Ok(path)
}
