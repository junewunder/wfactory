use std::path::Path;

use jiff::Timestamp;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::latest_checks::latest_of;
use crate::pull_request::{CheckState, Standing, job_of_link};
use crate::references::is_repository_name;
use crate::remarks::{Remark, RemarkThread, remarks};
use crate::words::{GithubRead, LEFT_OUT, NOT_THE_FACTORYS_WORDS, WordsFrom, github_read};
use crate::{Error, Gh, ToolAnswer};

const LISTED_AT_ONCE: usize = 50;
const ROOM_FOR_FRAMES: usize = 2 * 1024;
const FOUND_FIELDS: &str = "id number title state createdAt labels(first:20){nodes{name}}";
const FILE_FIELDS: &str =
    ".[] | {filename, previous_filename, status, additions, deletions, patch}";
const FOR_CHANGES: &str = "id,number,state,url,isCrossRepository,changedFiles";
const FOR_CHECKS: &str = "id,number,state,url,isCrossRepository,headRefOid,statusCheckRollup";
const MAY_HOLD_OTHERS_WORDS: &str = "another account wrote or edited the pull request, or its branch is in another repository, so they may hold that account's words";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GithubAsk {
    Issue { number: u64 },
    Pr { number: u64 },
    Job { number: u64 },
    Issues(ListedBy),
    Prs(ListedBy),
    Changes { number: u64, file: Option<String> },
    Checks { number: u64 },
    Threads { number: u64 },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListedBy {
    pub state: Option<WhichListed>,
    pub label: Option<String>,
    pub author: Option<String>,
    pub words: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhichListed {
    #[default]
    Open,
    Closed,
    Merged,
    All,
}

impl WhichListed {
    fn name(self) -> &'static str {
        match self {
            WhichListed::Open => "open",
            WhichListed::Closed => "closed",
            WhichListed::Merged => "merged",
            WhichListed::All => "open or closed",
        }
    }

    fn qualifier(self) -> &'static str {
        match self {
            WhichListed::Open => " is:open",
            WhichListed::Closed => " is:closed",
            WhichListed::Merged => " is:merged",
            WhichListed::All => "",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Listed {
    Issues,
    PullRequests,
}

impl Listed {
    fn noun(self) -> &'static str {
        match self {
            Listed::Issues => "issue",
            Listed::PullRequests => "pr",
        }
    }

    fn plural(self) -> &'static str {
        match self {
            Listed::Issues => "issues",
            Listed::PullRequests => "pull requests",
        }
    }
}

impl GithubAsk {
    pub fn by_number(&self) -> Option<(GithubRead, u64)> {
        match self {
            GithubAsk::Issue { number } => Some((GithubRead::Issue, *number)),
            GithubAsk::Pr { number } => Some((GithubRead::Pr, *number)),
            GithubAsk::Job { number } => Some((GithubRead::Job, *number)),
            GithubAsk::Issues(_)
            | GithubAsk::Prs(_)
            | GithubAsk::Changes { .. }
            | GithubAsk::Checks { .. }
            | GithubAsk::Threads { .. } => None,
        }
    }

    pub fn answer(&self, gh: &Gh, dir: &Path, room: usize) -> Result<ToolAnswer, Error> {
        match self {
            GithubAsk::Issue { number } => github_read(gh, dir, GithubRead::Issue, *number),
            GithubAsk::Pr { number } => github_read(gh, dir, GithubRead::Pr, *number),
            GithubAsk::Job { number } => github_read(gh, dir, GithubRead::Job, *number),
            GithubAsk::Issues(by) => list(gh, dir, Listed::Issues, by),
            GithubAsk::Prs(by) => list(gh, dir, Listed::PullRequests, by),
            GithubAsk::Changes { number, file } => {
                changes(gh, dir, *number, given(file.as_ref()), room)
            }
            GithubAsk::Checks { number } => failed_checks(gh, dir, *number),
            GithubAsk::Threads { number } => threads(gh, dir, *number),
        }
    }
}

fn given(text: Option<&String>) -> Option<&str> {
    text.map(|text| text.trim()).filter(|text| !text.is_empty())
}

impl ListedBy {
    fn qualifiers(&self, listed: Listed) -> Result<String, Error> {
        let state = self.state.unwrap_or_default();
        if (listed, state) == (Listed::Issues, WhichListed::Merged) {
            return Err(Error::IssuesDoNotMerge);
        }
        let mut search = format!("is:{}", listed.noun());
        search.push_str(state.qualifier());
        if let Some(label) = given(self.label.as_ref()) {
            search.push_str(&format!(" label:{}", quoted(label)));
        }
        if let Some(author) = given(self.author.as_ref()) {
            let is_a_login = author
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_@/[]".contains(c));
            if !is_a_login {
                return Err(Error::NotALogin {
                    author: author.to_owned(),
                });
            }
            search.push_str(&format!(" author:{author}"));
        }
        for word in self.words.iter().flat_map(|words| words.split_whitespace()) {
            search.push_str(&format!(" {}", quoted(word)));
        }
        search.push_str(" sort:created-desc");
        Ok(search)
    }
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace(['"', '\\'], " ").trim())
}

#[derive(Deserialize)]
struct SearchAnswer {
    data: SearchData,
}

#[derive(Deserialize)]
struct SearchData {
    search: Search,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Search {
    issue_count: usize,
    nodes: Vec<Found>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    id: String,
    number: u64,
    title: String,
    state: String,
    created_at: Timestamp,
    labels: Labels,
}

#[derive(Deserialize)]
struct Labels {
    nodes: Vec<Label>,
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

impl Found {
    fn line(&self, now: Timestamp) -> String {
        let labels: Vec<&str> = self
            .labels
            .nodes
            .iter()
            .map(|label| label.name.as_str())
            .collect();
        let labels = match labels.as_slice() {
            [] => String::new(),
            labels => format!(" [{}]", labels.join(", ")),
        };
        on_one_line(&format!(
            "#{} {}, opened {}{labels}: {}",
            self.number,
            self.state,
            how_long_ago(self.created_at, now),
            self.title
        ))
    }
}

fn on_one_line(text: &str) -> String {
    text.split(['\n', '\r']).collect::<Vec<_>>().join(" ")
}

fn how_long_ago(then: Timestamp, now: Timestamp) -> String {
    let minutes = now.duration_since(then).as_mins().max(0);
    let (count, unit) = match minutes {
        0..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    format!("{} ago", counted(count, unit))
}

fn counted(count: impl std::fmt::Display + PartialEq<i64>, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

fn read_as<T: DeserializeOwned>(gh: &Gh, asked: &str, answer: &str) -> Result<T, Error> {
    serde_json::from_str(answer).map_err(|error| not_as_asked(gh, asked, answer, &error))
}

fn not_as_asked(gh: &Gh, asked: &str, answer: &str, error: &serde_json::Error) -> Error {
    Error::GhAnswer {
        asked: asked.to_owned(),
        answer: gh.answer_in_an_error(answer),
        why: error.to_string(),
    }
}

fn repository_asked(gh: &Gh, dir: &Path) -> Result<String, Error> {
    let path = "repos/{owner}/{repo}";
    let answer = gh.run(dir, &["api", path, "--jq", ".full_name"])?;
    let name = answer.trim();
    if !is_repository_name(name) || name.contains(char::is_whitespace) {
        return Err(Error::GhAnswer {
            asked: format!("api {path}"),
            answer: gh.answer_in_an_error(&answer),
            why: String::from("the repository to list must be named as owner/name"),
        });
    }
    Ok(name.to_owned())
}

fn list(gh: &Gh, dir: &Path, listed: Listed, by: &ListedBy) -> Result<ToolAnswer, Error> {
    let qualifiers = by.qualifiers(listed)?;
    let repository = repository_asked(gh, dir)?;
    let search = format!("search=repo:{repository} {qualifiers}");
    let query = format!(
        "query=query ListedOnGithub($search:String!){{search(query:$search,type:ISSUE,first:{LISTED_AT_ONCE}){{issueCount nodes{{... on Issue{{{FOUND_FIELDS}}} ... on PullRequest{{{FOUND_FIELDS}}}}}}}}}"
    );
    let answer = gh.run(dir, &["api", "graphql", "-f", &query, "-f", &search])?;
    let asked = format!("a list of {}", listed.plural());
    let SearchAnswer {
        data: SearchData { search: found },
    } = read_as(gh, &asked, &answer)?;
    let kind = format!(
        "{} {}",
        by.state.unwrap_or_default().name(),
        listed.plural()
    );
    if found.nodes.is_empty() {
        return Ok(ToolAnswer::from(format!("No {kind} match.")));
    }
    let texts = found
        .nodes
        .iter()
        .map(|entry| (entry.number, entry.id.as_str()));
    let trusted = gh.trusted_among(dir, listed.noun(), texts)?;
    let now = gh.clock.now();
    let mut left_out = 0;
    let lines: Vec<String> = found
        .nodes
        .iter()
        .map(|entry| {
            if trusted.text(&entry.id) {
                entry.line(now)
            } else {
                left_out += 1;
                format!("#{} {}, {LEFT_OUT}", entry.number, entry.state)
            }
        })
        .collect();
    let more = match found.issue_count.saturating_sub(lines.len()) {
        0 => String::from("0 more."),
        more => format!("{more} more: narrow the list by state, label, author or words."),
    };
    let mut said = format!("{} {kind}, newest first, and {more}", lines.len());
    if left_out > 0 {
        said.push_str(&format!(
            "\n{LEFT_OUT}: {left_out} of them with only number and state, since {NOT_THE_FACTORYS_WORDS}"
        ));
    }
    Ok(ToolAnswer::from(said).outside(asked, lines.join("\n")))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequestSeen {
    id: String,
    number: u64,
    state: String,
    url: String,
    is_cross_repository: bool,
    #[serde(default)]
    changed_files: usize,
    #[serde(default)]
    head_ref_oid: String,
    #[serde(default)]
    status_check_rollup: Vec<CheckState>,
}

impl PullRequestSeen {
    fn on(gh: &Gh, dir: &Path, number: u64, fields: &str) -> Result<PullRequestSeen, Error> {
        let number = number.to_string();
        let answer = gh.run(dir, &["pr", "view", &number, "--json", fields])?;
        read_as(gh, &format!("pr view {number}"), &answer)
    }

    fn may_be_shown(&self, gh: &Gh, dir: &Path) -> Result<bool, Error> {
        if gh.words_from == WordsFrom::Everyone {
            return Ok(true);
        }
        if self.is_cross_repository {
            return Ok(false);
        }
        let asking = gh.asking_about("pr", [self.number]);
        Ok(asking.trusted(dir, &[&self.id])?.text(&self.id))
    }

    fn named(&self) -> String {
        format!(
            "Pull request {} ({}, {})",
            self.number, self.state, self.url
        )
    }

    fn left_out(&self, what: &str) -> ToolAnswer {
        ToolAnswer::from(format!(
            "{}\n{LEFT_OUT}: {what}, since {MAY_HOLD_OTHERS_WORDS}",
            self.named()
        ))
    }
}

#[derive(Deserialize)]
struct ChangedFile {
    filename: String,
    previous_filename: Option<String>,
    status: String,
    additions: u64,
    deletions: u64,
    patch: Option<String>,
}

impl ChangedFile {
    fn is_at(&self, path: &str) -> bool {
        self.filename == path || self.previous_filename.as_deref() == Some(path)
    }

    fn line(&self) -> String {
        let mut notes = Vec::new();
        match &self.previous_filename {
            Some(before) => notes.push(format!("{} from {before}", self.status)),
            None if self.status != "modified" => notes.push(self.status.clone()),
            None => {}
        }
        if self.patch.is_none() {
            notes.push(String::from("no diff on GitHub"));
        }
        let notes = match notes.as_slice() {
            [] => String::new(),
            notes => format!(" ({})", notes.join(", ")),
        };
        on_one_line(&format!(
            "{} +{} -{}{notes}",
            self.filename, self.additions, self.deletions
        ))
    }

    fn diff(&self) -> Option<String> {
        let before = self.previous_filename.as_ref().unwrap_or(&self.filename);
        self.patch
            .as_ref()
            .map(|patch| format!("diff --git a/{before} b/{}\n{patch}", self.filename))
    }
}

fn changes(
    gh: &Gh,
    dir: &Path,
    number: u64,
    file: Option<&str>,
    room: usize,
) -> Result<ToolAnswer, Error> {
    let seen = PullRequestSeen::on(gh, dir, number, FOR_CHANGES)?;
    if !seen.may_be_shown(gh, dir)? {
        return Ok(seen.left_out("its diff and the names of its files"));
    }
    let endpoint = format!("repos/{{owner}}/{{repo}}/pulls/{number}/files?per_page=100");
    let answer = gh.run(dir, &["api", "--paginate", &endpoint, "--jq", FILE_FIELDS])?;
    let files: Vec<ChangedFile> = serde_json::Deserializer::from_str(&answer)
        .into_iter()
        .collect::<Result<_, _>>()
        .map_err(|error| not_as_asked(gh, &format!("the files of {number}"), &answer, &error))?;
    if let Some(path) = file {
        return diff_of_one(&seen, &files, path);
    }
    let lines: Vec<String> = files.iter().map(ChangedFile::line).collect();
    let lines = lines.join("\n");
    let diffs: Vec<String> = files.iter().filter_map(ChangedFile::diff).collect();
    let diff = diffs.join("\n");
    let mut said = format!(
        "{} changes {}.",
        seen.named(),
        count_of(seen.changed_files, "file")
    );
    if files.len() < seen.changed_files {
        said.push_str(&format!(" GitHub lists only {} of them.", files.len()));
    }
    let fits = lines.len() + diff.len() + ROOM_FOR_FRAMES <= room;
    if !fits {
        said.push_str(&format!(
            " The whole diff has {} bytes, too many for one answer: for the diff of one file, ask again with kind changes, number {number} and its path as file.",
            diff.len()
        ));
    }
    let answer = ToolAnswer::from(said);
    if files.is_empty() {
        return Ok(answer);
    }
    let answer = answer.outside(format!("the files pull request {number} changes"), lines);
    Ok(if fits && !diff.is_empty() {
        answer.outside(format!("the diff of pull request {number}"), diff)
    } else {
        answer
    })
}

fn count_of(things: usize, noun: &str) -> String {
    counted(i64::try_from(things).unwrap_or(i64::MAX), noun)
}

fn diff_of_one(
    seen: &PullRequestSeen,
    files: &[ChangedFile],
    path: &str,
) -> Result<ToolAnswer, Error> {
    let number = seen.number;
    let changed =
        files
            .iter()
            .find(|file| file.is_at(path))
            .ok_or_else(|| Error::NotAChangedFile {
                number,
                path: path.to_owned(),
            })?;
    let said = format!(
        "{} changes {path}: {} lines added, {} removed.",
        seen.named(),
        changed.additions,
        changed.deletions
    );
    Ok(match changed.diff() {
        Some(diff) => ToolAnswer::from(said)
            .outside(format!("the diff of {path} in pull request {number}"), diff),
        None => ToolAnswer::from(format!(
            "{said} GitHub gives no diff of it: it is binary, too large, or only its name or mode changed."
        )),
    })
}

fn failed_checks(gh: &Gh, dir: &Path, number: u64) -> Result<ToolAnswer, Error> {
    let seen = PullRequestSeen::on(gh, dir, number, FOR_CHECKS)?;
    if !seen.may_be_shown(gh, dir)? {
        return Ok(seen.left_out("the names of its checks"));
    }
    let latest = latest_of(&seen.status_check_rollup);
    let failed: Vec<String> = latest
        .iter()
        .filter(|check| check.standing() == Standing::Failed)
        .map(|check| failed_line(check))
        .collect();
    let without_a_result = latest
        .iter()
        .filter(|check| {
            matches!(
                check.standing(),
                Standing::Pending | Standing::Cancelled | Standing::NeedsApproval
            )
        })
        .count();
    let said = format!(
        "{}: {} of {} checks failed at {}, and {without_a_result} have no result.",
        seen.named(),
        failed.len(),
        latest.len(),
        seen.head_ref_oid
    );
    if failed.is_empty() {
        return Ok(ToolAnswer::from(said));
    }
    Ok(ToolAnswer::from(format!(
        "{said} For the failed log of a job, ask with kind job and its number."
    ))
    .outside(
        format!("the failed checks of pull request {number}"),
        failed.join("\n"),
    ))
}

fn failed_line(check: &CheckState) -> String {
    let workflow = match &check.workflow_name {
        Some(name) if !name.is_empty() => format!(" ({name})"),
        _ => String::new(),
    };
    let link = check.link();
    let found_at = match link.as_deref().map(|link| (job_of_link(link), link)) {
        Some((Some(job), _)) => format!("job {job}"),
        Some((None, link)) if !link.is_empty() => format!("no job, see {link}"),
        _ => String::from("no job"),
    };
    on_one_line(&format!("{}{workflow}: {found_at}", check.named()))
}

struct ThreadSeen<'a> {
    thread: &'a RemarkThread,
    heard: Vec<&'a Remark>,
    left_out: usize,
}

impl ThreadSeen<'_> {
    fn shown(&self) -> String {
        let RemarkThread {
            id,
            path,
            line,
            is_resolved,
            is_outdated,
        } = self.thread;
        let mut shown = on_one_line(path);
        if let Some(line) = line {
            shown.push_str(&format!(":{line}"));
        }
        shown.push_str(if *is_resolved { ", resolved" } else { ", open" });
        if *is_outdated {
            shown.push_str(", outdated: a later push changed that place");
        }
        shown.push_str(&format!(", thread {id}"));
        if self.left_out > 0 {
            shown.push_str(&format!(
                ", {LEFT_OUT} {}",
                count_of(self.left_out, "comment")
            ));
        }
        for remark in &self.heard {
            let by = match &remark.author {
                Some(author) if author.is_an_app => format!("{} (app)", author.login),
                Some(author) => author.login.clone(),
                None => String::from("a deleted account"),
            };
            shown.push_str(&format!("\n  {by}, {}, {}", remark.at, remark.url));
            for line in remark.text.lines() {
                shown.push_str(&format!("\n    {line}"));
            }
        }
        shown
    }
}

fn threads(gh: &Gh, dir: &Path, number: u64) -> Result<ToolAnswer, Error> {
    let said = remarks(gh, dir, number)?;
    let mut seen: Vec<ThreadSeen> = Vec::new();
    let heard = said
        .heard
        .iter()
        .map(|remark| (&remark.place, Some(remark)));
    let left_out = said.left_out.iter().map(|place| (place, None));
    for (thread, remark) in heard
        .chain(left_out)
        .filter_map(|(place, remark)| Some((place.thread()?, remark)))
    {
        let at = match seen.iter().position(|one| one.thread.id == thread.id) {
            Some(at) => at,
            None => {
                seen.push(ThreadSeen {
                    thread,
                    heard: Vec::new(),
                    left_out: 0,
                });
                seen.len() - 1
            }
        };
        match remark {
            Some(remark) => seen[at].heard.push(remark),
            None => seen[at].left_out += 1,
        }
    }
    seen.sort_by_key(|one| one.thread.is_resolved);
    let open = seen.iter().filter(|one| !one.thread.is_resolved);
    let outdated = open.clone().filter(|one| one.thread.is_outdated).count();
    let mut own = format!(
        "Pull request {number} has {} on its files: {} open, {outdated} of them outdated, and {} resolved. Open ones come first.",
        count_of(seen.len(), "thread"),
        open.clone().count(),
        seen.len() - open.count(),
    );
    let left_out: usize = seen.iter().map(|one| one.left_out).sum();
    if left_out > 0 {
        let unheard = seen.iter().filter(|one| one.heard.is_empty()).count();
        own.push_str(&format!(
            "\n{LEFT_OUT}: {} in these threads, since other accounts wrote or edited them. Threads with nothing else, not shown: {unheard}",
            count_of(left_out, "comment"),
        ));
    }
    let shown: Vec<String> = seen
        .iter()
        .filter(|one| !one.heard.is_empty())
        .map(ThreadSeen::shown)
        .collect();
    let answer = ToolAnswer::from(own);
    Ok(if shown.is_empty() {
        answer
    } else {
        answer.outside(
            format!("the threads on the files of pull request {number}"),
            shown.join("\n\n"),
        )
    })
}
