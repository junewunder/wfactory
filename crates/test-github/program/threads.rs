use crate::github::GitHub;
use crate::json::{Json, null, object, text};
use crate::pull_request::PullRequest;
use crate::{Answer, Refused};

pub const FILE: &str = "threads";
const COMMENTS: &str = "comments";
const OF_A_PULL_REQUEST: &str = "PR_wf_";

struct Threads<'a> {
    of: PullRequest<'a>,
    all: Vec<Json>,
    nth: usize,
}

fn unknown(id: &str) -> Refused {
    Refused::because(format!(
        "gh: Could not resolve to a node with the global id of '{id}'."
    ))
}

fn holding<'a>(github: &'a GitHub, id: &str) -> Answer<Option<Threads<'a>>> {
    for of in github.pull_requests()? {
        let Json::List(all) = Json::read(&of.list(FILE)?)? else {
            continue;
        };
        if let Some(nth) = all
            .iter()
            .position(|one| one.text_of("id").is_ok_and(|held| held == id))
        {
            return Ok(Some(Threads { of, all, nth }));
        }
    }
    Ok(None)
}

impl Threads<'_> {
    fn keeps(self) -> Answer {
        self.of.write(FILE, &Json::List(self.all).to_string())
    }
}

fn said(github: &GitHub, id: String, url: String, body: &str) -> Answer<Json> {
    Ok(object([
        ("id", text(id)),
        ("url", text(url)),
        ("body", text(body)),
        ("createdAt", text(github.now()?)),
        ("state", text("SUBMITTED")),
        ("author", Json::read(&github.viewer()?)?),
        ("editor", null()),
        ("lastEditedAt", null()),
    ]))
}

pub fn found(github: &GitHub, id: &str) -> Answer<Option<Json>> {
    Ok(holding(github, id)?.map(|mut threads| threads.all.swap_remove(threads.nth)))
}

pub fn replies(github: &GitHub, id: &str, body: &str) -> Answer {
    let mut threads = holding(github, id)?.ok_or_else(|| unknown(id))?;
    let mut comments = threads.all[threads.nth].list_of(COMMENTS);
    let comment = format!("{}_{}_{}", threads.of.number, threads.nth, comments.len());
    let url = format!("{}#discussion_r{comment}", threads.of.url()?);
    comments.push(said(github, format!("PRRC_wf_{comment}"), url, body)?);
    threads.all[threads.nth].set(COMMENTS, Json::List(comments));
    threads.keeps()
}

pub fn resolves(github: &GitHub, id: &str) -> Answer {
    let mut threads = holding(github, id)?.ok_or_else(|| unknown(id))?;
    threads.all[threads.nth].set("isResolved", Json::Word(String::from("true")));
    threads.keeps()
}

pub fn comments(github: &GitHub, subject: &str, body: &str) -> Answer {
    let of = subject
        .strip_prefix(OF_A_PULL_REQUEST)
        .map(|number| PullRequest::new(github, number))
        .filter(PullRequest::is_there)
        .ok_or_else(|| unknown(subject))?;
    let Json::List(mut comments) = Json::read(&of.list(COMMENTS)?)? else {
        return Err(unknown(subject));
    };
    let comment = format!("{}_{}", of.number, comments.len());
    let url = format!("{}#issuecomment-{comment}", of.url()?);
    comments.push(said(github, format!("IC_wf_{comment}"), url, body)?);
    of.write(COMMENTS, &Json::List(comments).to_string())
}
