use std::collections::BTreeSet;
use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};
use wf::Gh;
use wf::anyhow::{self, Context};

use crate::digest::{MOST_CHARS, Options};
use crate::listing::{read_if_kept, write_whole};
use crate::owner_needs::OpenQuestion;
use crate::report::Report;

pub const DIGEST_TARGET_FILE: &str = "goals-digest.json";
const LOCK_FILE: &str = "goals-digest.lock";
const DIGEST_OPENS: &str = "<!-- wf goals digest:";
const DECISIONS_OPEN: &str = "<!-- wf goals decisions:";
const MARK_CLOSES: &str = " -->";
const NO_WIDTH: char = '\u{200b}';
const COMMENTS: &str = "query=query DigestComments($owner:String!,$name:String!,$number:Int!,$endCursor:String){repository(owner:$owner,name:$name){issue(number:$number){comments(first:100,after:$endCursor){nodes{fullDatabaseId body viewerDidAuthor} pageInfo{hasNextPage endCursor}}}}}";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigestTarget {
    pub repo: String,
    pub issue: u64,
    pub notify_decisions: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Posting {
    Writes,
    OnlyShows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Wrote {
    NewDigest,
    EditedDigest,
    NewDecisions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommentWrite {
    pub what: Wrote,
    pub comment: Option<String>,
    pub body: String,
}

#[derive(Deserialize)]
struct Page {
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    repository: Repository,
}

#[derive(Deserialize)]
struct Repository {
    issue: Issue,
}

#[derive(Deserialize)]
struct Issue {
    comments: Comments,
}

#[derive(Deserialize)]
struct Comments {
    nodes: Vec<Comment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Comment {
    full_database_id: String,
    body: String,
    viewer_did_author: bool,
}

impl DigestTarget {
    pub fn url(&self) -> String {
        format!("https://github.com/{}/issues/{}", self.repo, self.issue)
    }

    pub fn kept(state_dir: &Path) -> anyhow::Result<Option<DigestTarget>> {
        let path = state_dir.join(DIGEST_TARGET_FILE);
        let Some(text) = read_if_kept(&path)? else {
            return Ok(None);
        };
        serde_json::from_slice(&text).map(Some).with_context(|| {
            format!(
                "cannot read which issue the digest goes to in {}: run goals digest --to ISSUE to write it again, or goals digest --off",
                path.display()
            )
        })
    }

    pub fn keep(&self, state_dir: &Path) -> anyhow::Result<()> {
        let path = state_dir.join(DIGEST_TARGET_FILE);
        write_whole(&path, &serde_json::to_string(self)?).with_context(|| {
            format!(
                "cannot keep which issue the digest goes to in {}",
                path.display()
            )
        })?;
        tracing::info!(
            name: "goals.digest_target_kept",
            repo = self.repo,
            issue = self.issue,
            notify_decisions = self.notify_decisions,
            "goals.digest_target_kept"
        );
        Ok(())
    }

    pub fn forget(state_dir: &Path) -> anyhow::Result<bool> {
        let path = state_dir.join(DIGEST_TARGET_FILE);
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            removed => removed.with_context(|| format!("cannot remove {}", path.display()))?,
        }
        tracing::info!(name: "goals.digest_target_removed", "goals.digest_target_removed");
        Ok(true)
    }

    pub fn post(
        &self,
        gh: &Gh,
        root: &Path,
        state_dir: &Path,
        (report, factory): (&Report, &str),
        posting: Posting,
    ) -> anyhow::Result<Vec<CommentWrite>> {
        let lock = state_dir.join(LOCK_FILE);
        let _one_at_a_time = File::create(&lock)
            .and_then(|file| file.lock().map(|()| file))
            .with_context(|| format!("cannot lock {}", lock.display()))?;
        let writes = self.writes(&self.own_comments(gh, root)?, report, factory);
        if posting == Posting::Writes {
            for write in &writes {
                self.write(gh, root, write)?;
            }
        }
        Ok(writes)
    }

    fn own_comments(&self, gh: &Gh, root: &Path) -> anyhow::Result<Vec<Comment>> {
        let (owner, name) = self
            .repo
            .split_once('/')
            .with_context(|| format!("{:?} is not owner/name", self.repo))?;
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
                &format!("number={}", self.issue),
            ],
        )?;
        let pages: Vec<Page> = serde_json::Deserializer::from_str(&answer)
            .into_iter()
            .collect::<Result<_, _>>()
            .with_context(|| {
                format!("gh's answer is not the pages of comments on {}", self.url())
            })?;
        Ok(pages
            .into_iter()
            .flat_map(|page| page.data.repository.issue.comments.nodes)
            .filter(|comment| comment.viewer_did_author)
            .collect())
    }

    fn writes(&self, own: &[Comment], report: &Report, factory: &str) -> Vec<CommentWrite> {
        let questions = &report.needs_the_owner.questions;
        let body = marked(DIGEST_OPENS, questions.iter(), &report.digest(factory).text);
        let standing = own
            .iter()
            .find_map(|comment| Some((comment, marked_in(DIGEST_OPENS, &comment.body)?)));
        let Some((comment, in_the_last)) = standing else {
            return vec![CommentWrite {
                what: Wrote::NewDigest,
                comment: None,
                body,
            }];
        };
        let told: BTreeSet<&str> = own
            .iter()
            .filter_map(|comment| marked_in(DECISIONS_OPEN, &comment.body))
            .flatten()
            .chain(in_the_last)
            .collect();
        let new: Vec<&OpenQuestion> = questions
            .iter()
            .filter(|question| self.notify_decisions && !told.contains(question.question.id()))
            .collect();
        let notice = (!new.is_empty()).then(|| CommentWrite {
            what: Wrote::NewDecisions,
            comment: None,
            body: marked(
                DECISIONS_OPEN,
                new.iter().copied(),
                &decisions(&new, factory),
            ),
        });
        let edit = (!is_the_same(&comment.body, &body)).then(|| CommentWrite {
            what: Wrote::EditedDigest,
            comment: Some(comment.full_database_id.clone()),
            body,
        });
        notice.into_iter().chain(edit).collect()
    }

    fn write(&self, gh: &Gh, root: &Path, write: &CommentWrite) -> anyhow::Result<()> {
        let (method, path) = match &write.comment {
            Some(comment) => (
                "PATCH",
                format!("repos/{}/issues/comments/{comment}", self.repo),
            ),
            None => (
                "POST",
                format!("repos/{}/issues/{}/comments", self.repo, self.issue),
            ),
        };
        let body = format!("body={}", write.body);
        gh.run(root, &["api", "--silent", "-X", method, &path, "-f", &body])?;
        tracing::info!(
            name: "goals.digest_written",
            repo = self.repo,
            issue = self.issue,
            what = ?write.what,
            comment = write.comment,
            "goals.digest_written"
        );
        Ok(())
    }
}

fn decisions(new: &[&OpenQuestion], factory: &str) -> String {
    let heading = match new {
        [_] => "A new decision needs the owner",
        _ => "New decisions need the owner",
    };
    let with_options = |shown| {
        let questions = new
            .iter()
            .flat_map(|question| question.digested(factory, shown));
        std::iter::once(heading.to_owned())
            .chain(questions)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let whole = with_options(Options::Shown);
    if whole.chars().count() <= MOST_CHARS {
        return whole;
    }
    with_options(Options::LeftOut)
}

fn marked<'q>(
    opens: &str,
    questions: impl Iterator<Item = &'q OpenQuestion>,
    text: &str,
) -> String {
    let ids: String = questions
        .map(|question| format!(" {}", question.question.id()))
        .collect();
    format!("{opens}{ids}{MARK_CLOSES}\n\n{}", notifies_nobody(text))
}

fn marked_in<'c>(opens: &str, body: &'c str) -> Option<impl Iterator<Item = &'c str> + use<'c>> {
    let ids = body
        .lines()
        .next()?
        .trim_end()
        .strip_prefix(opens)?
        .strip_suffix(MARK_CLOSES)?;
    Some(ids.split_whitespace())
}

fn notifies_nobody(text: &str) -> String {
    text.replace('@', &format!("@{NO_WIDTH}"))
        .replace('<', &format!("<{NO_WIDTH}"))
}

fn is_the_same(posted: &str, body: &str) -> bool {
    posted.replace("\r\n", "\n").trim_end() == body.trim_end()
}

#[cfg(test)]
mod tests {
    use super::{DIGEST_OPENS, is_the_same, marked, marked_in, notifies_nobody};

    #[test]
    fn a_marker_counts_only_as_the_first_line_and_a_quoted_text_can_hold_none() {
        let ids = |body: &str| -> Option<Vec<String>> {
            Some(marked_in(DIGEST_OPENS, body)?.map(str::to_owned).collect())
        };
        assert_eq!(ids(&marked(DIGEST_OPENS, [].iter(), "x")), Some(Vec::new()));
        let two = format!("{DIGEST_OPENS} q:a q:7 -->\r\n\r\nx");
        assert_eq!(ids(&two), Some(vec!["q:a".into(), "q:7".into()]));
        assert_eq!(ids(&format!("> quoted\n{two}")), None);
        let hidden = notifies_nobody("ping @keeper <!-- gone");
        assert!(!hidden.contains("@k") && !hidden.contains("<!"), "{hidden}");
    }

    #[test]
    fn line_ends_github_changed_are_no_change_of_the_text() {
        assert!(is_the_same("a\r\n\r\nb", "a\n\nb\n"));
        assert!(!is_the_same("a\n\nb", "a\n\nc"));
    }
}
