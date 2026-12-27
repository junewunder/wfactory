#[cfg(test)]
mod tests;

use wf::anyhow::{self, Result};
use wf::{AlreadyOpen, FiledAs, Wished, WishedIn, Wishes};

use crate::intake::issues::{Filed, Issues};
use crate::propose::close;
use crate::request::Request;

const TITLE_LEFT_OUT: &str = "its title is left out, since another account wrote it";

pub const WISHES: Wishes = Wishes {
    already_open: |at, wished| on_github(at, |issues| already_open(issues, wished)),
    file: |at, wished| on_github(at, |issues| file(issues, wished, at.state_dir)),
};

fn on_github<T>(
    at: &WishedIn<'_>,
    asks: impl FnOnce(&Issues<'_>) -> Result<T>,
) -> Result<T, String> {
    let repo = (crate::QUEUE.repository)(at.root)?;
    asks(&Issues {
        gh: at.gh,
        root: at.root,
        repo: &repo,
    })
    .map_err(|error: anyhow::Error| format!("{error:#}"))
}

fn as_request<'a>(wished: &Wished<'a>) -> Request<'a> {
    Request {
        title: wished.title,
        why: wished.why,
        words: wished.words,
    }
}

fn filed_as(issues: &Issues<'_>, issue: &Filed, shown: String) -> FiledAs {
    FiledAs {
        key: wf::issue_key(issues.repo, issue.number),
        shown,
    }
}

fn already_open(issues: &Issues<'_>, wished: &Wished<'_>) -> Result<AlreadyOpen> {
    let body = as_request(wished).body()?;
    let mut found = issues.open()?;
    found.retain(|issue| close(&issue.title, wished.title));
    if found.is_empty() {
        return Ok(AlreadyOpen::default());
    }
    let ours = issues.in_the_factorys_words(&found)?;
    Ok(AlreadyOpen {
        this_wish: found
            .iter()
            .find(|issue| ours.contains(&issue.number) && issue.is_exactly(wished.title, &body))
            .map(|issue| filed_as(issues, issue, issue.shown())),
        close: found
            .iter()
            .map(|issue| {
                let shown = if ours.contains(&issue.number) {
                    issue.shown()
                } else {
                    format!("#{}, {TITLE_LEFT_OUT}", issue.number)
                };
                filed_as(issues, issue, shown)
            })
            .collect(),
    })
}

fn file(issues: &Issues<'_>, wished: &Wished<'_>, state_dir: &std::path::Path) -> Result<FiledAs> {
    let filed =
        as_request(wished).file(issues, state_dir, lane::issue_comments::Filing::Automatic)?;
    Ok(filed_as(issues, &filed, filed.shown()))
}
