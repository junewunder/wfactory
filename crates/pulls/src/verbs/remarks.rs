use clap::Args;
use jiff::Timestamp;
use lane::{Gh, Remark, RemarkPlace, Remarks};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wf::{Checkout, ToolAnswer};

use crate::branch::{NUMBER, pull_request_meant};
use crate::discussion::{Discussion, Talk, Who};
use crate::merging::Merging;
use crate::reading::{Account, Nodes, Requested, asked};
use crate::text::one_line;
use crate::verb::{Said, Verb};

const ROOM_FOR_TEXTS: usize = 20 * 1024;
const SOMEONE: &str = "a deleted account";
const STANDING: &str = "query=query PullRequestStanding($owner:String!,$name:String!,$number:Int!){\
    viewer{__typename login} repository(owner:$owner,name:$name){pullRequest(number:$number){\
    id url state headRefOid author{__typename login} \
    reviewRequests(first:100){nodes{requestedReviewer{__typename ...on User{login} ...on Bot{login} ...on Mannequin{login} ...on Team{combinedSlug}}}} \
    latestReviews(first:100){nodes{state submittedAt author{__typename login} commit{oid}}} \
    reviews(first:1,states:PENDING){totalCount}}}}";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    viewer: Account,
    repository: OfPullRequest,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfPullRequest {
    pull_request: Standing,
}

#[derive(Deserialize)]
pub struct Commit {
    pub oid: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestReview {
    pub state: String,
    pub submitted_at: Option<Timestamp>,
    pub author: Option<Account>,
    pub commit: Option<Commit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unsent {
    pub total_count: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Standing {
    pub id: String,
    pub url: String,
    pub state: String,
    pub head_ref_oid: String,
    author: Option<Account>,
    pub review_requests: Option<Nodes<Requested>>,
    pub latest_reviews: Option<Nodes<LatestReview>>,
    #[serde(rename = "reviews")]
    pub unsent_of_our_own: Option<Unsent>,
}

pub struct PullRequest {
    pub number: u64,
    pub standing: Standing,
    pub us: Vec<Who>,
}

impl PullRequest {
    pub fn read(gh: &Gh, checkout: &Checkout<'_>, number: u64) -> anyhow::Result<PullRequest> {
        let of = format!("number={number}");
        let Answer { viewer, repository } = asked(gh, checkout.root, STANDING, &["-F", &of], &[])?;
        let standing = repository.pull_request;
        let us = [Some(&viewer), standing.author.as_ref()];
        Ok(PullRequest {
            number,
            us: us.into_iter().flatten().map(Who::from).collect(),
            standing,
        })
    }
}

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    #[arg(value_name = "NUMBER", help = NUMBER, value_parser = clap::value_parser!(u64).range(1..))]
    #[serde(default)]
    number: Option<u64>,
}

impl Verb for List {
    const NAME: &'static str = "remarks";
    const ABOUT: &'static str = "List the remarks on a pull request that are not settled yet, each with a short name to give to answer";

    fn properties() -> Value {
        json!({"number": {"type": "integer", "minimum": 1, "description": NUMBER}})
    }

    fn answer(&self, checkout: &Checkout<'_>, _: &Merging) -> anyhow::Result<Said> {
        let open = remarks(checkout, self.number)?;
        let own = ToolAnswer::from(open.human());
        let answer = match open.open.is_empty() {
            true => own,
            false => own.outside(
                format!("the open remarks on pull request {}", open.number),
                open.texts(),
            ),
        };
        Ok(Said {
            answer,
            json: serde_json::to_value(&open)?,
            exit: 0,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Comment {
    pub by: Option<String>,
    pub at: Timestamp,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MadeIn {
    Thread,
    Review,
    PlainComment,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenRemark {
    pub name: String,
    pub by: Option<String>,
    pub at: Timestamp,
    pub url: String,
    pub made_in: MadeIn,
    pub path: Option<String>,
    pub line: Option<u64>,
    pub is_outdated: bool,
    pub is_called_fixed_in_an_open_thread: bool,
    pub said: Vec<Comment>,
}

fn login(remark: &Remark) -> Option<String> {
    remark.author.as_ref().map(|author| author.login.clone())
}

impl OpenRemark {
    pub fn of(discussion: &Discussion, talk: &Talk) -> Option<OpenRemark> {
        let latest = talk.latest()?;
        let thread = talk.place.thread();
        Some(OpenRemark {
            name: discussion.name_of(latest),
            by: login(latest),
            at: latest.at,
            url: latest.url.clone(),
            made_in: match talk.place {
                RemarkPlace::Thread(_) => MadeIn::Thread,
                RemarkPlace::Review => MadeIn::Review,
                RemarkPlace::PlainComment => MadeIn::PlainComment,
            },
            path: thread.and_then(|thread| thread.path_if_its_names_are_read.clone()),
            line: thread.and_then(|thread| thread.line),
            is_outdated: thread.is_some_and(|thread| thread.is_outdated),
            is_called_fixed_in_an_open_thread: talk.is_reopened(),
            said: talk
                .said
                .iter()
                .map(|(remark, text)| Comment {
                    by: login(remark),
                    at: remark.at,
                    text: (*text).to_owned(),
                })
                .collect(),
        })
    }

    pub fn all(discussion: &Discussion) -> Vec<OpenRemark> {
        discussion
            .open()
            .filter_map(|talk| OpenRemark::of(discussion, talk))
            .collect()
    }

    pub fn human(&self) -> String {
        let by = self.by.as_deref().unwrap_or(SOMEONE);
        let made = match (self.made_in, &self.path) {
            (MadeIn::Review, _) => format!("the review by {by}"),
            (MadeIn::PlainComment, _) => format!("a comment by {by}"),
            (MadeIn::Thread, None) => format!("{by} on a file whose name is left out"),
            (MadeIn::Thread, Some(path)) => {
                let line = self.line.map(|line| format!(":{line}"));
                format!("{by} at {}{}", one_line(path), line.unwrap_or_default())
            }
        };
        let outdated = match self.is_outdated {
            true => ", on lines changed since",
            false => "",
        };
        let reopened = match self.is_called_fixed_in_an_open_thread {
            true => ", answered as fixed and its thread is open",
            false => "",
        };
        format!(
            "- {}: {made}{outdated}{reopened}, {} {}",
            self.name, self.at, self.url
        )
    }

    fn text(&self) -> String {
        let said = self.said.iter().map(|comment| {
            let by = comment.by.as_deref().unwrap_or(SOMEONE);
            let lines = comment.text.lines().map(|line| format!("\n    {line}"));
            format!("\n  {by}, {}:{}", comment.at, lines.collect::<String>())
        });
        format!("{}{}", self.name, said.collect::<String>())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenRemarks {
    pub number: u64,
    pub url: String,
    pub open: Vec<OpenRemark>,
    pub left_out: usize,
}

pub fn remarks_counted(count: usize) -> String {
    match count {
        0 => String::from("no open remark"),
        1 => String::from("1 open remark"),
        many => format!("{many} open remarks"),
    }
}

pub fn left_out_in_words(count: usize) -> Option<String> {
    (count > 0).then(|| {
        format!(
            "Left out, since accounts this factory does not read wrote them, and settled by nothing here: {count} × text in an open place"
        )
    })
}

impl OpenRemarks {
    pub fn human(&self) -> String {
        let mut lines = vec![format!(
            "#{} has {}. {}",
            self.number,
            remarks_counted(self.open.len()),
            self.url
        )];
        lines.extend(self.open.iter().map(OpenRemark::human));
        lines.extend(left_out_in_words(self.left_out));
        lines.join("\n")
    }

    fn texts(&self) -> String {
        let texts: Vec<String> = self.open.iter().map(OpenRemark::text).collect();
        let whole: usize = texts.iter().map(String::len).sum();
        let share = match whole > ROOM_FOR_TEXTS {
            true => ROOM_FOR_TEXTS / texts.len().max(1),
            false => ROOM_FOR_TEXTS,
        };
        let texts = texts.iter().map(|text| {
            if text.len() <= share {
                return text.clone();
            }
            let kept = &text[..text.floor_char_boundary(share)];
            format!(
                "{kept}…\n  (cut here, {} bytes more at its link)",
                text.len() - kept.len()
            )
        });
        texts.collect::<Vec<_>>().join("\n\n")
    }
}

pub fn everything_said(gh: &Gh, checkout: &Checkout<'_>, number: u64) -> anyhow::Result<Remarks> {
    Ok(lane::remarks(gh, checkout.root, number)?)
}

pub fn remarks(checkout: &Checkout<'_>, number: Option<u64>) -> anyhow::Result<OpenRemarks> {
    let number = pull_request_meant(checkout, number)?;
    let gh = checkout.gh.asking_about(crate::NAME, [number]);
    let pull_request = PullRequest::read(&gh, checkout, number)?;
    let said = everything_said(&gh, checkout, number)?;
    let discussion = Discussion::of(&said, &pull_request.us);
    Ok(OpenRemarks {
        number,
        url: pull_request.standing.url,
        open: OpenRemark::all(&discussion),
        left_out: discussion.left_out,
    })
}
