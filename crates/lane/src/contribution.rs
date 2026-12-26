use std::collections::BTreeSet;
use std::io;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracker::{Ensured, NewUnit, Tracker, Unit, UnitId, branch_from_key, is_commit_id};

use crate::fork::repository_on;
use crate::words::VIEWER_FIELD;
use crate::{Drafts, Error, Git, Roles, Take, TakeFailed, Took};

const PREFIX: &str = "pull:";

#[derive(Debug, Serialize, Deserialize)]
pub struct Contribution {
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub author: String,
    pub head: String,
    pub confirmed_by: String,
    pub note: String,
    pub text: Option<String>,
    pub co_authors: Vec<String>,
}

impl Contribution {
    pub fn of(unit: &Unit) -> Option<Self> {
        let key = unit.key.as_deref()?;
        key.strip_prefix(PREFIX)?;
        let pull: Self = unit.payload().ok()?;
        (key == pull.key()
            && unit.starts_from.as_ref() == Some(&pull.head)
            && is_commit_id(&pull.head)
            && pull.co_authors.iter().all(|name| valid_identity(name)))
        .then_some(pull)
    }

    fn key(&self) -> String {
        format!("{PREFIX}{}#{}", self.repo, self.number)
    }

    fn title(&self) -> String {
        format!("Finish pull request #{} by @{}", self.number, self.author)
    }

    fn body(&self) -> String {
        let mut body = format!(
            "{} at {}.\n\n{} wrote:\n\n{}",
            self.title(),
            self.head,
            self.confirmed_by,
            self.note
        );
        if let Some(text) = &self.text {
            body.push_str(&format!(
                "\n\nOriginal pull request (GitHub text):\n\n{text}"
            ));
        }
        body
    }
}

#[derive(Debug, Serialize)]
pub struct TakenUp {
    pub id: UnitId,
    pub key: String,
    pub branch: String,
    pub starts_from: String,
}

pub(crate) fn take_queued(
    take: &mut Take<'_>,
    repo: &str,
    kind: &str,
) -> Result<Option<Took>, TakeFailed> {
    let (now, holder, ttl) = (take.now, take.holder, take.ttl);
    let tracker = take.tracker().with_only_kinds(Some(&[kind.to_owned()]));
    let prefix = format!("{PREFIX}{}#", repo.to_ascii_lowercase());
    let ids: Vec<_> = tracker
        .queued_unfenced(&prefix, now)?
        .iter()
        .filter(|unit| Contribution::of(unit).is_some())
        .map(|unit| unit.id)
        .collect();
    if ids.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        tracker
            .with_only_units(Some(&ids))
            .claim(holder, ttl, now)?
            .into(),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pull {
    number: u64,
    state: String,
    url: String,
    title: String,
    body: String,
    head_ref_oid: String,
    base_ref_oid: String,
    changed_files: usize,
    files: Files,
}

#[derive(Deserialize)]
struct Files {
    nodes: Vec<File>,
}

#[derive(Deserialize)]
struct File {
    path: String,
}

impl Drafts {
    pub fn take_up(
        &self,
        tracker: &mut Tracker<'_>,
        number: u64,
        note: &str,
        kind: &str,
        now: Timestamp,
        confirm: impl FnOnce(&str) -> io::Result<String>,
    ) -> Result<TakenUp, TakeFailed> {
        if self.repo.fork.is_some() {
            return Err(String::from(
                "take up a pull request in a factory that pushes to the project itself",
            )
            .into());
        }
        if note.trim().is_empty() {
            return Err(String::from("give --note with what the pull request still needs").into());
        }
        let git = Git::limited_to(self.git_limit);
        let root = &self.repo.root;
        let remote = &self.repo.remote;
        let repo = repository_on(&git, root, remote)
            .map_err(Error::from)?
            .to_ascii_lowercase();
        let _span = tracing::info_span!("take_up", repo, number).entered();
        let roles = Roles::new(&self.gh, root, &repo);
        let writer = || {
            let role = roles.signed_in(None)?;
            if !role.may_merge() {
                return Err(TakeFailed::from(format!(
                    "take-up needs write access: {}",
                    role.why
                )));
            }
            Ok(role.login)
        };
        let login = writer()?;
        let (mut pull, base, files) = self.read_contribution(&repo, number, note, &login)?;
        let key = pull.key();
        let branch = branch_from_key(&key);
        if let Some(unit) = tracker.unit_named(&key)? {
            return Err(format!("{key} already has unit {} here", unit.id).into());
        }
        let head = &pull.head;
        let prompt = format!(
            "{} in {repo}\nHead {head}\n{files}\nType the full commit ID to allow this code to run in the factory:",
            pull.title()
        );
        let answer = confirm(&prompt).map_err(|e| format!("could not read confirmation: {e}"))?;
        if answer.trim() != head {
            return Err(format!("commit {head} was not confirmed, so no unit was added").into());
        }
        if writer()? != login {
            return Err(String::from(
                "the signed-in account changed: confirm again as the same account",
            )
            .into());
        }
        let reference = format!("refs/heads/{branch}");
        if git
            .ran(root, &["show-ref", "--verify", "--quiet", &reference])
            .map_err(Error::from)?
            .code
            != Some(1)
        {
            return Err(
                format!("cannot create {branch} here: check for an existing local branch").into(),
            );
        }
        git.run(
            root,
            &[
                "fetch",
                "-q",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-recurse-submodules",
                remote,
                head,
                &base,
            ],
        )
        .map_err(Error::from)?;
        let authors = git
            .run(
                root,
                &[
                    "log",
                    "--no-show-signature",
                    "--format=%an <%ae>",
                    &format!("{base}..{head}"),
                ],
            )
            .map_err(Error::from)?;
        let identities: BTreeSet<_> = authors
            .lines()
            .filter(|name| valid_identity(name))
            .map(str::to_owned)
            .collect();
        pull.co_authors = identities.into_iter().collect();
        if pull.co_authors.is_empty() {
            pull.co_authors.push(format!(
                "{} <{}@users.noreply.github.com>",
                pull.author, pull.author
            ));
        }
        let new = NewUnit {
            title: &pull.title(),
            body: &pull.body(),
            kind,
            starts_from: Some(head),
            payload: Some(&serde_json::json!(pull)),
            ..NewUnit::default()
        };
        let pushed = git
            .run(
                root,
                &[
                    "push",
                    "--porcelain",
                    &format!("--force-with-lease={reference}:"),
                    remote,
                    &format!("{head}:{reference}"),
                ],
            )
            .map_err(Error::from)?;
        if !pushed.lines().any(|line| line.starts_with("*\t")) {
            return Err(
                format!("{remote} already has {branch}: another factory took up {key}").into(),
            );
        }
        let id = match tracker.ensure_outside(&key, &new, now) {
            Ok(Ensured::Added(id)) => id,
            Ok(Ensured::Exists(unit)) => {
                return Err(format!("{key} already has unit {} here", unit.id).into());
            }
            Err(error) => {
                git.run(
                    root,
                    &[
                        "push",
                        &format!("--force-with-lease={reference}:{head}"),
                        remote,
                        &format!(":{reference}"),
                    ],
                )
                .map_err(|undo| {
                    format!("{error}. Could not undo the creation of {branch}: {undo}")
                })?;
                return Err(error.into());
            }
        };
        git.run(root, &["update-ref", &crate::start_ref(id), head])
            .map_err(Error::from)?;
        tracing::info!(name: "pull_request.taken_up", unit = id.0, branch, head, login, "pull_request.taken_up");
        Ok(TakenUp {
            id,
            key,
            branch,
            starts_from: pull.head,
        })
    }

    fn read_contribution(
        &self,
        repo: &str,
        number: u64,
        note: &str,
        login: &str,
    ) -> Result<(Contribution, String, String), TakeFailed> {
        let (owner, name) = repo
            .split_once('/')
            .ok_or_else(|| format!("expected owner/repository, got {repo}"))?;
        let written = self.gh.words_from.written_fields();
        let query = format!(
            "query=query TakeUp($owner:String!,$name:String!,$endCursor:String){{{VIEWER_FIELD} repository(owner:$owner,name:$name){{pullRequest(number:{number}){{number state url title body headRefOid baseRefOid {written} changedFiles files(first:100,after:$endCursor){{nodes{{path}} pageInfo{{hasNextPage endCursor}}}}}}}}}}"
        );
        let gh = self.gh.impatient().asking_about("pr", [number]);
        let args = [
            "api",
            "graphql",
            "--paginate",
            "--slurp",
            "-f",
            &query,
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("name={name}"),
        ];
        let raw = gh.run(&self.repo.root, &args).map_err(Error::from)?;
        let pages: Vec<Value> = serde_json::from_str(&raw).map_err(Error::from)?;
        let mut pages = pages.iter().map(|page| &page["data"]);
        let first = pages
            .next()
            .ok_or_else(|| format!("GitHub did not return pull request #{number}"))?;
        let node = &first["repository"]["pullRequest"];
        let mut pr = Pull::deserialize(node).map_err(Error::from)?;
        if pr.number != number
            || pr.state != "OPEN"
            || !is_commit_id(&pr.head_ref_oid)
            || !is_commit_id(&pr.base_ref_oid)
        {
            return Err(
                format!("choose an open pull request with a full commit ID in {repo}").into(),
            );
        }
        let viewer = &first["viewer"];
        if viewer["login"] != login || viewer["__typename"] != "User" {
            return Err(String::from(
                "take up the pull request signed in as a person with write access",
            )
            .into());
        }
        let trusted = gh
            .judge(&self.repo.root, Some(repo), viewer)?
            .trusts(node)?;
        for page in pages {
            let more =
                Pull::deserialize(&page["repository"]["pullRequest"]).map_err(Error::from)?;
            if more.head_ref_oid != pr.head_ref_oid
                || more.base_ref_oid != pr.base_ref_oid
                || more.state != "OPEN"
            {
                return Err(format!(
                    "pull request #{number} changed while listing files: try again"
                )
                .into());
            }
            pr.files.nodes.extend(more.files.nodes);
        }
        if pr.files.nodes.len() != pr.changed_files {
            return Err(
                format!("GitHub left files out of pull request #{number}: try again").into(),
            );
        }
        let files = pr
            .files
            .nodes
            .iter()
            .map(|file| format!("  {:?}", file.path))
            .collect::<Vec<_>>()
            .join("\n");
        let pull = Contribution {
            repo: repo.to_owned(),
            number,
            url: pr.url,
            head: pr.head_ref_oid,
            author: node["author"]["login"]
                .as_str()
                .unwrap_or(crate::words::GITHUBS_NAME_FOR_A_DELETED_ACCOUNT)
                .to_owned(),
            confirmed_by: login.to_owned(),
            note: note.to_owned(),
            text: trusted.then(|| format!("{}\n\n{}", pr.title, pr.body)),
            co_authors: Vec::new(),
        };
        Ok((pull, pr.base_ref_oid, files))
    }
}

fn valid_identity(name: &str) -> bool {
    !name.chars().any(char::is_control)
        && name
            .strip_suffix('>')
            .and_then(|s| s.split_once(" <"))
            .is_some_and(|(name, email)| {
                !name.is_empty()
                    && !name.contains(['<', '>'])
                    && !email.is_empty()
                    && !email.contains(['<', '>', ' '])
            })
}
