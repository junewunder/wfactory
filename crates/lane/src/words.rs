use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::check_reports::{A_RUN_LEFT_NOTHING, left_by_job};
use crate::job_log::{in_the_log, whole_log_of};
use crate::labels_from::{Approval, Approvers, Edits, Labelings, missing_label};
use crate::pull_request::may_be_read_later;
use crate::{Error, Gh, May, Roles, ToolAnswer, ToolError};

pub const NOT_THE_FACTORYS_WORDS: &str = "another account wrote its text or edited it last, and a label does not make that safe to read: copy it into an issue of your own and label that one";
pub const LEFT_OUT: &str = "leftOut";
pub(crate) const VIEWER_FIELD: &str = "viewer{login __typename}";
pub(crate) const WRITTEN_FIELDS: &str =
    "author{login __typename} editor{login __typename} lastEditedAt";
pub(crate) const GITHUBS_NAME_FOR_A_DELETED_ACCOUNT: &str = "ghost";
pub(crate) const BOT_SUFFIX: &str = "[bot]";
const ASKED_AT_ONCE: usize = 100;
const END_OF_A_LOG_BYTES: usize = 24 * 1024;
const NO_LOG_THERE: [&str; 2] = ["log not found", "HTTP 410"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WordsFrom {
    SignedInAccount,
    SignedInAccountAnd(&'static [&'static str]),
    WhoCanPush,
    #[default]
    Everyone,
    Nobody,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Account {
    login: String,
    #[serde(rename = "__typename", alias = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct WorkflowRun {
    #[serde(deserialize_with = "Option::deserialize")]
    actor: Option<Account>,
    #[serde(deserialize_with = "Option::deserialize")]
    triggering_actor: Option<Account>,
    #[serde(deserialize_with = "Option::deserialize")]
    head_repository: Option<Repository>,
    repository: Repository,
}

#[derive(PartialEq, Eq, Deserialize)]
struct Repository {
    full_name: String,
}

impl Account {
    pub(crate) fn signed_in(viewer: &Value) -> Result<String, Error> {
        Account::deserialize(viewer)
            .map_err(|error| error.to_string())
            .and_then(|account| {
                account
                    .name()
                    .ok_or_else(|| String::from("GitHub names no account for this sign-in"))
            })
            .map_err(|why| Error::SignedInUnknown { why })
    }

    pub(crate) fn of_app(slug: String) -> Account {
        Account {
            login: slug,
            kind: String::from("Bot"),
        }
    }

    pub(crate) fn login_to_ask_about(self) -> String {
        match self.kind.as_str() {
            "User" => self.login,
            "Bot" if self.login.ends_with(BOT_SUFFIX) => self.login,
            "Bot" => format!("{}{BOT_SUFFIX}", self.login),
            _ => String::new(),
        }
    }

    pub(crate) fn name(&self) -> Option<String> {
        let login = self.login.trim().to_ascii_lowercase();
        if login.is_empty() || login == GITHUBS_NAME_FOR_A_DELETED_ACCOUNT {
            return None;
        }
        match self.kind.as_str() {
            "User" => Some(login),
            "Bot" => Some(format!(
                "{}{BOT_SUFFIX}",
                login.strip_suffix(BOT_SUFFIX).unwrap_or(&login)
            )),
            _ => None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Written {
    #[serde(deserialize_with = "Option::deserialize")]
    author: Option<Account>,
    #[serde(deserialize_with = "Option::deserialize")]
    editor: Option<Account>,
    #[serde(deserialize_with = "Option::deserialize")]
    last_edited_at: Option<String>,
}

pub(crate) enum JobSaid {
    Log(String),
    WithoutALog(String),
}

#[derive(Debug)]
pub(crate) enum Judge<'a> {
    TrustsAll,
    Trusts(BTreeSet<String>),
    Writers {
        gh: &'a Gh,
        dir: &'a Path,
        repo: String,
        known: BTreeMap<String, May>,
        recent_roles: bool,
    },
}

impl Judge<'_> {
    pub(crate) fn use_recent_roles(&mut self) {
        if let Judge::Writers { recent_roles, .. } = self {
            *recent_roles = true;
        }
    }

    pub(crate) fn trusts_account(&mut self, account: Option<&Account>) -> Result<bool, Error> {
        self.hears(account.and_then(Account::name), None)
    }

    fn hears(&mut self, name: Option<String>, association: Option<&str>) -> Result<bool, Error> {
        let Some(login) = name else {
            return Ok(matches!(self, Judge::TrustsAll));
        };
        match self {
            Judge::TrustsAll => Ok(true),
            Judge::Trusts(names) => Ok(names.contains(&login)),
            Judge::Writers {
                gh,
                dir,
                repo,
                known,
                recent_roles,
            } => {
                if !crate::roles::can_be_a_login(&login) {
                    return Ok(false);
                }
                let may = match known.entry(login) {
                    Entry::Occupied(entry) => *entry.get(),
                    Entry::Vacant(entry) => {
                        let roles = Roles::new(gh, dir, repo);
                        let role = if *recent_roles {
                            roles.of(entry.key())?
                        } else {
                            roles.of_now(entry.key())?
                        };
                        if role.may == May::Unknown {
                            tracing::warn!(name: "words.by_association", repo = %repo, login = role.login,
                                "GitHub did not give write access information, using only owner, member or collaborator association");
                        }
                        *entry.insert(role.may)
                    }
                };
                Ok(match may {
                    May::ApproveAndMerge => true,
                    May::Unknown => {
                        matches!(association, Some("OWNER" | "MEMBER" | "COLLABORATOR"))
                    }
                    May::OnlySuggest | May::Approve => false,
                })
            }
        }
    }

    pub(crate) fn trusts(&mut self, node: &Value) -> Result<bool, Error> {
        if matches!(self, Judge::TrustsAll) {
            return Ok(true);
        }
        let written = Written::deserialize(node).map_err(|error| Error::WriterUnknown {
            why: error.to_string(),
        })?;
        let author = written.author.as_ref().and_then(Account::name);
        let editor = written.editor.as_ref().and_then(Account::name);
        let edited = written.editor.is_some() || written.last_edited_at.is_some();
        let same = author == editor;
        let association = match self {
            Judge::Writers { repo, .. }
                if node["repository"]["nameWithOwner"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(repo)) =>
            {
                node["authorAssociation"].as_str()
            }
            _ => None,
        };
        Ok(self.hears(author, association)? && (!edited || same || self.hears(editor, None)?))
    }
}

fn says_there_is_no_log(error: &Error) -> bool {
    matches!(
        error,
        Error::Tool(ToolError::Failed { stderr, .. })
            if NO_LOG_THERE.iter().any(|words| stderr.contains(words))
    )
}

impl WordsFrom {
    pub(crate) fn written_fields(self) -> String {
        match self {
            WordsFrom::WhoCanPush => format!(
                "{WRITTEN_FIELDS} authorAssociation ... on RepositoryNode{{repository{{nameWithOwner}}}}"
            ),
            _ => WRITTEN_FIELDS.to_owned(),
        }
    }
}

impl Gh {
    pub(crate) fn judge<'a>(
        &'a self,
        dir: &'a Path,
        repo: Option<&str>,
        viewer: &Value,
    ) -> Result<Judge<'a>, Error> {
        let named: &[&str] = match self.words_from {
            WordsFrom::WhoCanPush => {
                return Ok(Judge::Writers {
                    gh: self,
                    dir,
                    repo: match repo {
                        Some(repo) => repo.to_owned(),
                        None => crate::github_ask::repository_asked(self, dir)?,
                    },
                    known: BTreeMap::new(),
                    recent_roles: false,
                });
            }
            WordsFrom::Everyone => return Ok(Judge::TrustsAll),
            WordsFrom::SignedInAccount | WordsFrom::Nobody => &[],
            WordsFrom::SignedInAccountAnd(named) => named,
        };
        let signed_in = Account::signed_in(viewer)?;
        Ok(Judge::Trusts(
            named
                .iter()
                .map(|name| name.to_ascii_lowercase())
                .chain([signed_in])
                .collect(),
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trusted {
    from: WordsFrom,
    ids: BTreeSet<String>,
    issue: Option<(String, Approval)>,
}

impl Trusted {
    pub fn everything() -> Trusted {
        Trusted {
            from: WordsFrom::Everyone,
            ids: BTreeSet::new(),
            issue: None,
        }
    }

    pub fn text(&self, id: &str) -> bool {
        self.text_refusal(id).is_none()
    }

    pub fn text_refusal(&self, id: &str) -> Option<&str> {
        if self.from == WordsFrom::Everyone || self.ids.contains(id) {
            return None;
        }
        match &self.issue {
            Some((approved, Approval::By(_))) if id == approved => None,
            Some((held, Approval::Held(why))) if id == held => Some(why),
            _ => Some(NOT_THE_FACTORYS_WORDS),
        }
    }

    pub fn comment(&self, id: &str) -> bool {
        self.from == WordsFrom::Everyone
            || (self.from != WordsFrom::Nobody && self.ids.contains(id))
    }
}

impl Gh {
    pub fn signed_in_login(&self, dir: &Path) -> Result<String, Error> {
        let query = format!("query=query SignedInAccount{{{VIEWER_FIELD}}}");
        let answer: Value =
            serde_json::from_str(&self.run(dir, &["api", "graphql", "-f", &query])?)?;
        answer["data"]["viewer"]["login"]
            .as_str()
            .filter(|login| !login.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| Error::SignedInUnknown {
                why: String::from("GitHub names no account for this sign-in"),
            })
    }

    pub fn trusted(&self, dir: &Path, ids: &[&str]) -> Result<Trusted, Error> {
        self.trusted_batches(dir, None, ids.iter().map(|&id| (0, id)))
    }

    pub fn trusted_among<'t>(
        &self,
        dir: &Path,
        noun: &str,
        texts: impl IntoIterator<Item = (u64, &'t str)>,
    ) -> Result<Trusted, Error> {
        self.trusted_batches(dir, Some(noun), texts)
    }

    fn trusted_batches<'t>(
        &self,
        dir: &Path,
        noun: Option<&str>,
        texts: impl IntoIterator<Item = (u64, &'t str)>,
    ) -> Result<Trusted, Error> {
        if self.words_from == WordsFrom::Everyone {
            return Ok(Trusted::everything());
        }
        let of: BTreeMap<&str, u64> = texts
            .into_iter()
            .filter(|(_, id)| !id.is_empty())
            .map(|(number, id)| (id, number))
            .collect();
        let ids: Vec<&str> = of.keys().copied().collect();
        let mut trusted = Trusted {
            from: self.words_from,
            ids: BTreeSet::new(),
            issue: None,
        };
        let fields = self.words_from.written_fields();
        let scope = self
            .approval_for
            .as_ref()
            .filter(|_| self.checks_approval_for_text());
        let issue = match scope {
            Some(_) => format!(
                "... on Issue{{number repository{{nameWithOwner}} labels(first:100){{nodes{{name}}}} {}}}",
                self.labelings_query()
            ),
            None => String::new(),
        };
        let query = format!(
            "query=query Writers($ids:[ID!]!){{{VIEWER_FIELD} nodes(ids:$ids){{id ... on Comment{{{fields}}} {issue}}}}}"
        );
        let mut writers = None;
        for batch in ids.chunks(ASKED_AT_ONCE) {
            let asking = noun.map(|noun| {
                let numbers: BTreeSet<u64> = batch.iter().map(|id| of[id]).collect();
                self.asking_about(noun, numbers)
            });
            let ids: Vec<String> = batch.iter().map(|id| format!("ids[]={id}")).collect();
            let mut args = vec!["api", "graphql", "-f", &query];
            args.extend(ids.iter().flat_map(|id| ["-f", id.as_str()]));
            let answer: Value =
                serde_json::from_str(&asking.as_ref().unwrap_or(self).run(dir, &args)?)?;
            if !answer["errors"].is_null() {
                return Err(Error::WriterUnknown {
                    why: String::from("GitHub answered the query for writers with errors"),
                });
            }
            let judge = match &mut writers {
                Some(judge) => judge,
                none => none.insert(self.judge(dir, None, &answer["data"]["viewer"])?),
            };
            for node in answer["data"]["nodes"].as_array().into_iter().flatten() {
                let Some(id) = node["id"].as_str().filter(|id| batch.contains(id)) else {
                    continue;
                };
                if judge.trusts(node)? {
                    trusted.ids.insert(id.to_owned());
                } else if let Some((at, label)) = scope
                    && node["number"] == at.number
                    && node["repository"]["nameWithOwner"]
                        .as_str()
                        .is_some_and(|repo| repo.eq_ignore_ascii_case(&at.repo))
                    && let Some(labels) = node["labels"]["nodes"].as_array()
                {
                    if !labels.iter().any(|item| item["name"] == *label) {
                        trusted.issue = Some((id.to_owned(), Approval::Held(missing_label(label))));
                        continue;
                    }
                    let issues = crate::Issues::new(self, dir, &at.repo);
                    let edits = Edits::deserialize(node)?;
                    let latest = Option::<Labelings>::deserialize(&node["labelings"])?;
                    let approval = Approvers::of(&issues, label, true).judged(
                        at.number,
                        latest,
                        Some(&edits),
                    )?;
                    trusted.issue = Some((id.to_owned(), approval));
                }
            }
            if self.words_from != WordsFrom::WhoCanPush {
                writers = None;
            }
        }
        Ok(trusted)
    }

    pub(crate) fn job_log(&self, dir: &Path, job: &str) -> Result<JobSaid, Error> {
        if self.words_from != WordsFrom::Everyone && !self.trusts_the_run_of(dir, job)? {
            return Err(Error::LogLeftOut {
                job: job.to_owned(),
            });
        }
        let args = ["run", "view", "--job", job, "--log-failed"];
        let unread = match self.run(dir, &args).map_err(Error::from) {
            Ok(log) if !log.trim().is_empty() => return Ok(JobSaid::Log(log)),
            Ok(_) => None,
            Err(error) if may_be_read_later(&error) => return Err(error),
            Err(error) => Some(error),
        };
        match (left_by_job(self, dir, job), unread) {
            (Ok(Some(left)), Some(unread)) if !says_there_is_no_log(&unread) => {
                Ok(JobSaid::WithoutALog(format!(
                    "The failed log of this job could not be read: {unread}\n\nThe job left this:\n\n{left}"
                )))
            }
            (Ok(Some(left)), _) => Ok(JobSaid::WithoutALog(format!(
                "GitHub has no failed log of this job. The job left this:\n\n{left}"
            ))),
            (Ok(None), None) => Ok(JobSaid::WithoutALog(format!(
                "GitHub has no failed log of this job, and {A_RUN_LEFT_NOTHING}"
            ))),
            (Err(error), _) if may_be_read_later(&error) => Err(error),
            (_, Some(unread)) => Err(unread),
            (Err(error), None) => Err(error),
        }
    }

    fn trusts_the_run_of(&self, dir: &Path, job: &str) -> Result<bool, Error> {
        let asking = self.asking_about("job", [job]);
        let job = format!("repos/{{owner}}/{{repo}}/actions/jobs/{job}");
        let run = self.run(dir, &["api", &job, "--jq", ".run_id"])?;
        let run = format!("repos/{{owner}}/{{repo}}/actions/runs/{run}");
        let run: WorkflowRun = serde_json::from_str(&self.run(dir, &["api", &run])?)?;
        if run.head_repository.as_ref() != Some(&run.repository) {
            return Ok(false);
        }
        let answer: Value = if self.words_from == WordsFrom::WhoCanPush {
            Value::Null
        } else {
            let query = format!("query=query SignedInAccount{{{VIEWER_FIELD}}}");
            serde_json::from_str(&asking.run(dir, &["api", "graphql", "-f", &query])?)?
        };
        let mut judge = asking.judge(
            dir,
            Some(&run.repository.full_name),
            &answer["data"]["viewer"],
        )?;
        Ok(judge.trusts_account(run.actor.as_ref())?
            && judge.trusts_account(run.triggering_actor.as_ref())?)
    }

    pub(crate) fn answer_in_an_error(&self, answer: &str) -> String {
        match self.words_from {
            WordsFrom::Everyone => answer.to_owned(),
            _ => format!(
                "{} bytes, left out since others may have written them",
                answer.len()
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GithubRead {
    Issue,
    Pr,
    Job,
}

const SAFE_IN_ANYONES: [&str; 3] = ["number", "state", "url"];
const DISCUSSION: [&str; 2] = ["comments", "reviews"];
const ASSIGNEES: &str = "assignees";

pub fn github_read(
    gh: &Gh,
    dir: &Path,
    kind: GithubRead,
    number: u64,
) -> Result<ToolAnswer, Error> {
    let number = number.to_string();
    let (noun, fields) = match kind {
        GithubRead::Issue => (
            "issue",
            "id,number,title,body,state,url,labels,assignees,comments",
        ),
        GithubRead::Pr => (
            "pr",
            "id,number,title,body,state,url,headRefOid,reviews,comments,statusCheckRollup",
        ),
        GithubRead::Job => {
            return Ok(match gh.job_log(dir, &number)? {
                JobSaid::Log(log) => ToolAnswer::from(whole_log_of([number.as_str()])).outside(
                    format!("the failed log of job {number}"),
                    in_the_log(&number, &log, END_OF_A_LOG_BYTES),
                ),
                JobSaid::WithoutALog(said) => {
                    ToolAnswer::new().outside(format!("what job {number} left on GitHub"), said)
                }
            });
        }
    };
    let of = match kind {
        GithubRead::Pr => format!("pull request {number}"),
        _ => format!("issue {number}"),
    };
    let answer = gh.run(dir, &[noun, "view", &number, "--json", fields])?;
    let shown: Value = serde_json::from_str(&answer)?;
    if gh.words_from == WordsFrom::Everyone {
        return Ok(with_texts_apart(shown, &of));
    }
    let id = |item: &Value| item["id"].as_str().unwrap_or_default().to_owned();
    let said = |list: &str| shown[list].as_array().cloned().unwrap_or_default();
    let ids: Vec<String> = DISCUSSION
        .iter()
        .flat_map(|list| said(list))
        .map(|item| id(&item))
        .chain([id(&shown)])
        .collect();
    let gh = gh.asking_about(noun, [&number]);
    let trusted = gh.trusted(dir, &ids.iter().map(String::as_str).collect::<Vec<_>>())?;
    let mut left_out = serde_json::Map::new();
    let mut kept = shown.as_object().cloned().unwrap_or_default();
    if let Some(why) = trusted.text_refusal(&id(&shown)) {
        kept.retain(|field, _| {
            SAFE_IN_ANYONES.contains(&field.as_str()) || DISCUSSION.contains(&field.as_str())
        });
        left_out.insert(String::from("titleAndBody"), Value::from(why));
    }
    if let Some(assignees) = kept.get_mut(ASSIGNEES).and_then(Value::as_array_mut) {
        for assignee in assignees {
            *assignee = json!({ "login": assignee["login"] });
        }
    }
    for list in DISCUSSION {
        if !kept.contains_key(list) {
            continue;
        }
        let all = said(list);
        let heard: Vec<Value> = all
            .iter()
            .filter(|item| trusted.comment(&id(item)))
            .cloned()
            .collect();
        if heard.len() < all.len() {
            left_out.insert(list.to_owned(), Value::from(all.len() - heard.len()));
        }
        kept.insert(list.to_owned(), Value::from(heard));
    }
    let mut answer = serde_json::Map::new();
    if !left_out.is_empty() {
        answer.insert(LEFT_OUT.to_owned(), Value::Object(left_out));
    }
    answer.extend(kept);
    Ok(with_texts_apart(Value::Object(answer), &of))
}

pub(crate) fn with_texts_apart(mut shown: Value, of: &str) -> ToolAnswer {
    let mut texts: Vec<(String, String)> = Vec::new();
    for field in ["title", "body"] {
        take_apart(
            &mut shown,
            field,
            format!("the {field} of {of}"),
            &mut texts,
        );
    }
    for (list, one) in DISCUSSION.into_iter().zip(["comment", "review"]) {
        let said = shown.get_mut(list).and_then(Value::as_array_mut);
        for (n, item) in said.into_iter().flatten().enumerate() {
            let by = match item["author"]["login"].as_str() {
                Some(login) => format!(", by {login}"),
                None => String::new(),
            };
            let source = format!("{one} {} on {of}{by}", n + 1);
            take_apart(item, "body", source, &mut texts);
        }
    }
    texts.into_iter().fold(
        ToolAnswer::from(shown.to_string()),
        |answer, (source, text)| answer.outside(source, text),
    )
}

fn take_apart(item: &mut Value, field: &str, source: String, texts: &mut Vec<(String, String)>) {
    if let Some(Value::String(text)) = item.get_mut(field)
        && !text.is_empty()
    {
        let text = std::mem::replace(text, format!("given below as {source}"));
        texts.push((source, text));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::WordsFrom::{Everyone, Nobody, SignedInAccount, SignedInAccountAnd};
    use super::{Trusted, WordsFrom};
    use crate::Error;

    fn account(login: &str, kind: &str) -> Value {
        json!({"login": login, "__typename": kind})
    }

    fn written(author: Value, editor: Value, last_edited_at: Value) -> Value {
        json!({"author": author, "editor": editor, "lastEditedAt": last_edited_at})
    }

    fn gh(words_from: WordsFrom) -> crate::Gh {
        crate::Gh {
            words_from,
            ..crate::Gh::on(crate::VirtualClock::new(jiff::Timestamp::UNIX_EPOCH))
        }
    }

    fn trusts(from: WordsFrom, node: &Value) -> bool {
        gh(from)
            .judge(std::path::Path::new("."), None, &account("Keeper", "User"))
            .unwrap()
            .trusts(node)
            .unwrap()
    }

    #[test]
    fn a_text_is_trusted_by_the_account_that_wrote_it_and_the_one_that_edited_it_last() {
        let keeper = || account("kEEPER", "User");
        let partner = || account("partner", "User");
        let at = || json!("2026-02-03T04:05:06Z");
        let and_partner = SignedInAccountAnd(&["Partner", "helper[bot]"]);
        for (node, alone, with_partner) in [
            (written(keeper(), Value::Null, Value::Null), true, true),
            (written(keeper(), keeper(), at()), true, true),
            (written(partner(), Value::Null, Value::Null), false, true),
            (written(keeper(), partner(), at()), false, true),
            (written(partner(), keeper(), at()), false, true),
            (written(keeper(), Value::Null, at()), false, false),
            (
                written(keeper(), account("stranger", "User"), Value::Null),
                false,
                false,
            ),
            (written(Value::Null, Value::Null, Value::Null), false, false),
            (
                written(account("ghost", "User"), Value::Null, Value::Null),
                false,
                false,
            ),
            (
                written(account("", "User"), Value::Null, Value::Null),
                false,
                false,
            ),
            (
                written(account("keeper", "Bot"), Value::Null, Value::Null),
                false,
                false,
            ),
            (
                written(account("keeper", "Mannequin"), Value::Null, Value::Null),
                false,
                false,
            ),
            (
                written(account("helper", "Bot"), Value::Null, Value::Null),
                false,
                true,
            ),
        ] {
            assert_eq!(trusts(SignedInAccount, &node), alone, "{node}");
            assert_eq!(trusts(Nobody, &node), alone, "{node}");
            assert_eq!(trusts(and_partner, &node), with_partner, "{node}");
            assert!(trusts(Everyone, &node), "{node}");
        }
    }

    #[test]
    fn an_unknown_signed_in_account_and_an_answer_without_a_writer_are_refused() {
        for viewer in [
            Value::Null,
            json!({"login": "keeper"}),
            account("", "User"),
            account("Ghost", "User"),
            account("keeper", "Organization"),
        ] {
            for from in [SignedInAccount, SignedInAccountAnd(&["partner"]), Nobody] {
                assert!(
                    matches!(
                        gh(from).judge(std::path::Path::new("."), None, &viewer),
                        Err(Error::SignedInUnknown { .. })
                    ),
                    "{viewer}"
                );
            }
        }
        let gh = gh(SignedInAccount);
        let mut judge = gh
            .judge(std::path::Path::new("."), None, &account("keeper", "User"))
            .unwrap();
        for field in ["author", "editor", "lastEditedAt"] {
            let mut node = written(account("keeper", "User"), Value::Null, Value::Null);
            node.as_object_mut().unwrap().remove(field);
            assert!(
                matches!(judge.trusts(&node), Err(Error::WriterUnknown { .. })),
                "{node}"
            );
        }
    }

    #[test]
    fn reading_nobody_drops_every_comment_and_keeps_the_signed_in_accounts_own_text() {
        let trusted = |from| Trusted {
            from,
            ids: [String::from("own")].into(),
            issue: None,
        };
        assert!(trusted(Nobody).text("own") && !trusted(Nobody).comment("own"));
        assert!(!trusted(Nobody).text("other"));
        assert!(trusted(SignedInAccount).comment("own"));
        assert!(!trusted(SignedInAccount).comment("other"));
        assert!(Trusted::everything().comment("other"));
    }
}
