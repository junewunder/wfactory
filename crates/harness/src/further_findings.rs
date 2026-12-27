use std::path::Path;

use wf::anyhow::Result;
use wf::{Cx, FurtherFindings, Gh, IssueRef, UnitId, as_one_list};

use crate::intake::issues::Issues;
use crate::intake::voice::Named;
use crate::observed::Hidden;

pub const GATHERED: &str = "further-findings.md";
const OPEN_ISSUES: &str = "issues?state=open&per_page=100";

struct Work {
    at: IssueRef,
    title: String,
    unit: UnitId,
}

pub fn file_under(cx: &mut Cx<'_>, gh: &Gh, at: &IssueRef, title: &str) {
    let gh = gh.clone();
    let work = Work {
        at: at.clone(),
        title: title.to_owned(),
        unit: cx.unit(),
    };
    let state_dir = cx.state_dir().to_owned();
    cx.file_or_keep_further_findings(GATHERED, move |findings, tree| {
        let hidden = Hidden::of(&tree.path);
        let findings: Vec<String> = findings.iter().map(|one| hidden.hide(one)).collect();
        work.file(&gh, &tree.path, &state_dir, &findings)
            .map_err(|error| format!("cannot file the further findings of the review: {error:#}"))
    });
}

impl Work {
    fn file(
        &self,
        gh: &Gh,
        root: &Path,
        state_dir: &Path,
        findings: &[String],
    ) -> Result<FurtherFindings> {
        let number = self.at.number;
        let issues = Issues {
            gh,
            root,
            repo: &self.at.repo,
        };
        let of = format!("of #{number}");
        let title = format!("What the later reviews of \"{}\" set aside", self.title);
        let body = self.body(findings);
        let draft = wf::json!({
            "title": title,
            "body": body,
            "source_key": Named::Further(&of).to_string(),
        });
        let issues =
            match issues.writing(lane::issue_comments::Filing::Automatic, state_dir, &draft) {
                Err(
                    kept @ lane::Error::DraftKept {
                        lookup_failed: false,
                        ..
                    },
                ) => {
                    return Ok(FurtherFindings::KeptLocal(kept.to_string()));
                }
                result => result?,
            };
        let already = issues
            .filed_as(OPEN_ISSUES, |named| {
                (named == Named::Further(&of)).then_some(())
            })?
            .into_iter()
            .next();
        let issue = match already {
            Some(((), issue)) => {
                let new: Vec<&str> = findings
                    .iter()
                    .filter(|one| !issue.says(one))
                    .map(String::as_str)
                    .collect();
                if !new.is_empty() {
                    issues.comment(&issue, &found_later(&new), self.unit)?;
                }
                issue
            }
            None => issues.propose(&title, &body, &[], self.unit, Named::Further(&of))?,
        };
        if !issues.under(number)?.contains(&issue.id) {
            issues.link_under(number, &issue)?;
        }
        Ok(FurtherFindings::Filed(issue.shown()))
    }

    fn body(&self, findings: &[String]) -> String {
        format!(
            "Reviews of the work on #{} found this. It was there already when an earlier review looked, the last fix did not cause it, and that issue did not ask for it, so the change went on without it. The words are the reviewers'.\n\n{}\n\n## Done when\n\n- Each finding above is fixed, or this issue says why it is right as it is.\n",
            self.at.number,
            as_one_list(findings.iter().map(String::as_str))
        )
    }
}

fn found_later(findings: &[&str]) -> String {
    format!(
        "A later review of the same work set this aside too:\n\n{}",
        as_one_list(findings.iter().copied())
    )
}

#[cfg(test)]
mod tests;
