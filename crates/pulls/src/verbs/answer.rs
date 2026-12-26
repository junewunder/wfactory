use std::fs::File;
use std::path::Path;

use anyhow::{Context, bail};
use clap::Args;
use jiff::Timestamp;
use lane::{Gh, Remark, RemarkAuthor, ToolError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wf::Checkout;

use crate::branch::{NUMBER, pull_request_meant};
use crate::discussion::{Discussion, How, Mark, Talk, Who};
use crate::merging::Merging;
use crate::reading::changed;
use crate::verb::{Said, Verb};
use crate::verbs::remarks::{
    OpenRemark, PullRequest, everything_said, left_out_in_words, remarks_counted,
};

const REMARK: &str = "The remark's name, as remarks lists it";
const FIXED: &str =
    "The remark is fixed: the commit that does it, already pushed. Its thread is resolved";
const NOTE: &str = "With fixed, what to say beside the commit";
const ANSWERED: &str = "The remark was a question: the answer to post. Its thread stays open";
const DECLINED: &str =
    "Nothing is changed for the remark: the reason to post. Its thread stays open";
const LOCK_FILE: &str = "pr-answers.lock";
const SHORTEST_COMMIT: usize = 7;
const LONGEST_COMMIT: usize = 64;
const NOT_FOUND: [&str; 2] = ["HTTP 404", "HTTP 422"];

const REPLY: &str = "query=mutation AnswerInThread($thread:ID!,$body:String!){\
    addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId:$thread,body:$body}){clientMutationId}}";
const COMMENT: &str = "query=mutation AnswerInComment($subject:ID!,$body:String!){\
    addComment(input:{subjectId:$subject,body:$body}){clientMutationId}}";
const RESOLVE: &str = "query=mutation ResolveThread($thread:ID!){\
    resolveReviewThread(input:{threadId:$thread}){clientMutationId}}";

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settle {
    #[arg(value_name = "REMARK", help = REMARK)]
    remark: String,
    #[arg(long, value_name = "COMMIT", help = FIXED)]
    #[serde(default)]
    fixed: Option<String>,
    #[arg(long, value_name = "TEXT", help = NOTE)]
    #[serde(default)]
    note: Option<String>,
    #[arg(long, value_name = "TEXT", help = ANSWERED)]
    #[serde(default)]
    answered: Option<String>,
    #[arg(long, value_name = "REASON", help = DECLINED)]
    #[serde(default)]
    declined: Option<String>,
    #[arg(long, value_name = "NUMBER", help = NUMBER, value_parser = clap::value_parser!(u64).range(1..))]
    #[serde(default)]
    number: Option<u64>,
}

impl Verb for Settle {
    const NAME: &'static str = "answer";
    const ABOUT: &'static str = "Settle one remark as fixed, answered or declined: posts the reply where the remark was made, says which remarks are left, and once none is left asks those who made them to look again";

    fn properties() -> Value {
        json!({
            "remark": {"type": "string", "description": REMARK},
            "fixed": {"type": "string", "description": FIXED},
            "note": {"type": "string", "description": NOTE},
            "answered": {"type": "string", "description": ANSWERED},
            "declined": {"type": "string", "description": DECLINED},
            "number": {"type": "integer", "minimum": 1, "description": NUMBER},
        })
    }

    fn answer(&self, checkout: &Checkout<'_>, _: &Merging) -> anyhow::Result<Said> {
        let answered = settled(checkout, self)?;
        Ok(Said {
            answer: answered.human().into(),
            json: serde_json::to_value(&answered)?,
            exit: 0,
        })
    }
}

enum Settlement<'a> {
    Fixed { commit: &'a str, note: &'a str },
    Answered(&'a str),
    Declined(&'a str),
}

impl Settle {
    fn settlement(&self) -> anyhow::Result<Settlement<'_>> {
        let settlement = match (&self.fixed, &self.answered, &self.declined) {
            (Some(commit), None, None) => Settlement::Fixed {
                commit: commit.trim(),
                note: self.note.as_deref().unwrap_or_default().trim(),
            },
            (None, Some(text), None) => Settlement::Answered(text.trim()),
            (None, None, Some(reason)) => Settlement::Declined(reason.trim()),
            _ => bail!(
                "a remark is settled in one way: give fixed with the commit, answered with the answer, or declined with the reason"
            ),
        };
        if self.note.is_some() && self.fixed.is_none() {
            bail!("note goes with fixed only: say everything in answered or declined");
        }
        match settlement {
            Settlement::Answered("") => bail!("answered needs the answer to post"),
            Settlement::Declined("") => bail!("declined needs the reason"),
            Settlement::Fixed { commit, .. } if !is_a_commit(commit) => {
                bail!("fixed needs the commit's hash, at least {SHORTEST_COMMIT} of its characters")
            }
            settlement => Ok(settlement),
        }
    }
}

fn is_a_commit(word: &str) -> bool {
    (SHORTEST_COMMIT..=LONGEST_COMMIT).contains(&word.len())
        && word.chars().all(|c| c.is_ascii_hexdigit())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotAsked {
    pub name: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Answered {
    pub number: u64,
    pub url: String,
    pub remark: String,
    pub how: How,
    pub is_posted_by_this_call: bool,
    pub left: Vec<OpenRemark>,
    pub left_out: usize,
    pub asked_to_look_again: Vec<String>,
    pub could_not_be_asked: Vec<NotAsked>,
}

impl Answered {
    pub fn human(&self) -> String {
        let posted = match self.is_posted_by_this_call {
            true => "",
            false => ": the same answer stood there already, so nothing was posted",
        };
        let mut lines = vec![
            format!(
                "{} on #{} is settled as {}{posted}.",
                self.remark,
                self.number,
                self.how.word()
            ),
            format!(
                "#{} has {} left. {}",
                self.number,
                remarks_counted(self.left.len()),
                self.url
            ),
        ];
        lines.extend(self.left.iter().map(OpenRemark::human));
        lines.extend(left_out_in_words(self.left_out));
        if !self.asked_to_look_again.is_empty() {
            lines.push(format!(
                "Asked to look again: {}",
                self.asked_to_look_again.join(", ")
            ));
        }
        lines.extend(
            self.could_not_be_asked
                .iter()
                .map(|not| format!("{} could not be asked to look again: {}", not.name, not.why)),
        );
        lines.join("\n")
    }
}

#[derive(Deserialize)]
struct Compared {
    status: String,
    sha: String,
    at: Timestamp,
}

struct Settling<'a> {
    gh: Gh,
    checkout: &'a Checkout<'a>,
    pull_request: PullRequest,
}

fn holds_answers(state_dir: &Path) -> anyhow::Result<File> {
    let path = state_dir.join(LOCK_FILE);
    let held = std::fs::create_dir_all(state_dir).and_then(|()| {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)?;
        file.lock()?;
        Ok(file)
    });
    held.with_context(|| format!("cannot lock {}", path.display()))
}

impl Settling<'_> {
    fn is_ours(&self, author: &RemarkAuthor) -> bool {
        self.pull_request.us.contains(&Who::from(author))
    }

    fn commit_that_fixes(
        &self,
        commit: &str,
        talk: &Talk<'_>,
        nth: usize,
    ) -> anyhow::Result<String> {
        let number = self.pull_request.number;
        let head = &self.pull_request.standing.head_ref_oid;
        let path = format!("repos/{{owner}}/{{repo}}/compare/{commit}...{head}?per_page=1");
        let filter = "{status, sha: .base_commit.sha, at: .base_commit.commit.committer.date}";
        let compared = match self
            .gh
            .run(self.checkout.root, &["api", &path, "--jq", filter])
        {
            Err(ToolError::Failed { stderr, .. })
                if NOT_FOUND.iter().any(|code| stderr.contains(code)) =>
            {
                bail!(
                    "GitHub does not know the commit {commit}, so it is not on the head of #{number}: push it first"
                )
            }
            compared => compared?,
        };
        let compared: Compared = serde_json::from_str(&compared)
            .with_context(|| format!("cannot tell whether {commit} is on the head of #{number}"))?;
        if !matches!(compared.status.as_str(), "ahead" | "identical") {
            bail!(
                "the commit {commit} is not on the head of #{number} on GitHub, which is {head}: push it to the pull request's branch first"
            );
        }
        let up_to_it = &talk.remarks[..=nth];
        let by_a_reviewer = up_to_it.iter().rev().find(|remark| {
            let author = remark.author.as_ref();
            !author.is_some_and(|author| self.is_ours(author))
        });
        let remark = by_a_reviewer.unwrap_or(&up_to_it[nth]);
        if compared.at < remark.at {
            bail!(
                "the commit {commit} is from {}, older than the remark of {}, so it cannot be its fix: name the commit made for it, or use answered to say that it was so before",
                compared.at,
                remark.at
            );
        }
        Ok(compared.sha)
    }

    fn posts(
        &self,
        talk: &Talk<'_>,
        remark: &Remark,
        mark: &Mark,
        text: &str,
    ) -> anyhow::Result<()> {
        let standing = &self.pull_request.standing;
        let Some(thread) = talk.place.thread() else {
            let body = format!(
                "body={}\nIn answer to {}:\n\n{text}",
                mark.line(),
                remark.url
            );
            let subject = format!("subject={}", standing.id);
            return changed(&self.gh, self.checkout.root, COMMENT, &[&subject, &body]);
        };
        let unsent = standing.unsent_of_our_own.as_ref();
        if unsent.is_some_and(|unsent| unsent.total_count > 0) {
            bail!(
                "this account has a review of #{} that is not sent yet, and a reply in a thread would wait in it unseen: send or discard that review first",
                self.pull_request.number
            );
        }
        let thread = format!("thread={}", thread.id);
        let body = format!("body={}\n{text}", mark.line());
        changed(&self.gh, self.checkout.root, REPLY, &[&thread, &body])
    }

    fn resolves(&self, talk: &Talk<'_>) -> anyhow::Result<()> {
        let Some(thread) = talk.place.thread().filter(|thread| !thread.is_resolved) else {
            return Ok(());
        };
        let thread = format!("thread={}", thread.id);
        changed(&self.gh, self.checkout.root, RESOLVE, &[&thread]).context(
            "the reply is posted and its thread is not resolved yet: make the same call again, which posts nothing twice",
        )
    }

    fn has_looked_since(&self, who: &Who, answered: Option<Timestamp>) -> bool {
        let standing = &self.pull_request.standing;
        let requested = standing.review_requests.iter().flat_map(|all| &all.nodes);
        let mut requested = requested.flatten().filter_map(|asked| asked.name());
        let reviews = standing.latest_reviews.iter().flat_map(|all| &all.nodes);
        let mut own = reviews
            .flatten()
            .filter(|review| review.author.as_ref().map(Who::from).as_ref() == Some(who));
        requested.any(|name| who.is_named(name))
            || own.any(|review| {
                let head = review.commit.as_ref().map(|commit| &commit.oid);
                let approved = review.state == "APPROVED" && head == Some(&standing.head_ref_oid);
                let later = answered.is_some_and(|answered| review.submitted_at > Some(answered));
                approved || later
            })
    }

    fn to_be_asked(&self, discussion: &Discussion<'_>, just_answered: Option<&str>) -> Vec<String> {
        let mut made: Vec<(Who, &RemarkAuthor, Option<Timestamp>)> = Vec::new();
        for talk in &discussion.talks {
            let is_new = talk
                .remarks
                .iter()
                .any(|remark| Some(remark.id.as_str()) == just_answered);
            let answered = talk.answered_at().filter(|_| !is_new);
            if answered.is_none() && !is_new {
                continue;
            }
            for author in talk.remarks.iter().filter_map(|one| one.author.as_ref()) {
                if self.is_ours(author) {
                    continue;
                }
                let who = Who::from(author);
                match made.iter_mut().find(|(known, _, _)| *known == who) {
                    Some((_, _, None)) => {}
                    Some((_, _, latest)) if is_new => *latest = None,
                    Some((_, _, latest)) => *latest = answered.max(*latest),
                    None => made.push((who, author, answered)),
                }
            }
        }
        made.into_iter()
            .filter(|(who, _, answered)| !self.has_looked_since(who, *answered))
            .map(|(_, author, _)| match author.is_an_app {
                true if !author.login.ends_with("[bot]") => format!("{}[bot]", author.login),
                _ => author.login.clone(),
            })
            .collect()
    }

    fn asks(&self, name: &str) -> Result<(), ToolError> {
        let path = format!(
            "repos/{{owner}}/{{repo}}/pulls/{}/requested_reviewers",
            self.pull_request.number
        );
        let reviewer = format!("reviewers[]={name}");
        let args = [
            "api", "--method", "POST", &path, "-f", &reviewer, "--silent",
        ];
        self.gh.run(self.checkout.root, &args).map(|_| ())
    }
}

fn why_not(error: ToolError) -> String {
    match error {
        ToolError::Failed { stderr, .. } => crate::text::one_line(&stderr),
        error => format!("{error}. Make the same call again to ask then"),
    }
}

pub fn settled(checkout: &Checkout<'_>, asked: &Settle) -> anyhow::Result<Answered> {
    let settlement = asked.settlement()?;
    let number = pull_request_meant(checkout, asked.number)?;
    let gh = checkout.gh.asking_about(crate::NAME, [number]);
    let _held = holds_answers(checkout.state_dir)?;
    let settling = Settling {
        pull_request: PullRequest::read(&gh, checkout, number)?,
        gh,
        checkout,
    };
    let us = &settling.pull_request.us;
    let said = everything_said(&settling.gh, checkout, number)?;
    let discussion = Discussion::of(&said, us);
    let Some((talk, nth)) = discussion.named(&asked.remark) else {
        let open: Vec<String> = OpenRemark::all(&discussion)
            .into_iter()
            .map(|remark| remark.name)
            .collect();
        bail!(
            "#{number} has no remark named {:?}. Open there: {}",
            asked.remark,
            match open.is_empty() {
                true => String::from("none"),
                false => open.join(", "),
            }
        );
    };
    let remark = talk.remarks[nth];
    let (how, text) = match settlement {
        Settlement::Fixed { commit, note } => {
            let commit = settling.commit_that_fixes(commit, talk, nth)?;
            let text = format!("Fixed in {commit}.\n\n{note}");
            (How::Fixed, text.trim_end().to_owned())
        }
        Settlement::Answered(text) => (How::Answered, text.to_owned()),
        Settlement::Declined(reason) => (How::Declined, format!("Declined: {reason}")),
    };
    let mark = Mark::of(how, remark, &text);
    let stood_already = talk.has_the_answer(&mark);
    if !stood_already {
        if let Some(latest) = talk.latest().filter(|latest| latest.id != remark.id) {
            bail!(
                "more was said there after {}: read it with remarks, and settle it all by its newest name, {}",
                discussion.name_of(remark),
                discussion.name_of(latest)
            );
        }
        settling.posts(talk, remark, &mark, &text)?;
    }
    let is_the_last_word =
        !stood_already || (talk.answered_last_with(&mark) && !talk.is_unanswered());
    if how == How::Fixed && is_the_last_word {
        settling.resolves(talk)?;
    }

    let name = discussion.name_of(remark);
    let said = everything_said(&settling.gh, checkout, number)?;
    let now = Discussion::of(&said, us);
    let is_settled = |talk: &Talk<'_>| {
        is_the_last_word && talk.latest().is_some_and(|latest| latest.id == remark.id)
    };
    let left: Vec<OpenRemark> = now
        .open()
        .filter(|talk| !is_settled(talk))
        .filter_map(|talk| OpenRemark::of(&now, talk))
        .collect();
    let mut answered = Answered {
        number,
        url: settling.pull_request.standing.url.clone(),
        remark: name,
        how,
        is_posted_by_this_call: !stood_already,
        left,
        left_out: now.left_out,
        asked_to_look_again: Vec::new(),
        could_not_be_asked: Vec::new(),
    };
    if answered.left.is_empty() && settling.pull_request.standing.state == "OPEN" {
        let just_answered = (!stood_already).then_some(remark.id.as_str());
        for name in settling.to_be_asked(&now, just_answered) {
            match settling.asks(&name) {
                Ok(()) => answered.asked_to_look_again.push(name),
                Err(error) => answered.could_not_be_asked.push(NotAsked {
                    name,
                    why: why_not(error),
                }),
            }
        }
    }
    Ok(answered)
}
