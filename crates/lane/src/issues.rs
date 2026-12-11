use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use serde::{Deserialize, Serialize};
use tracker::Outside;

use crate::command::Run;
use crate::{Error, Gh};

pub const GITHUB_KEY_PREFIX: &str = "github:";
pub const ISSUE_FIELDS: &str = "number,title,body,state,url,labels,assignees";
pub const ISSUE_LIST_LIMIT: u32 = 100;
pub const ISSUE_COMMAND_LIMIT: SignedDuration = SignedDuration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub state: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub labels: Vec<IssueLabel>,
    #[serde(default)]
    pub assignees: Vec<Assignee>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct IssueLabel {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Assignee {
    pub login: String,
}

impl Issue {
    pub fn is_open(&self) -> bool {
        self.state.eq_ignore_ascii_case("open")
    }

    pub fn has_label(&self, name: &str) -> bool {
        self.labels.iter().any(|label| label.name == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct IssueRef {
    pub repo: String,
    pub number: u64,
}

impl IssueRef {
    pub fn key(&self) -> String {
        issue_key(&self.repo, self.number)
    }
}

pub fn issue_key(repo: &str, number: u64) -> String {
    format!("{GITHUB_KEY_PREFIX}{repo}#{number}")
}

#[derive(Debug, Clone)]
pub struct Issues {
    gh: Gh,
    dir: PathBuf,
    repo: String,
}

impl Issues {
    pub fn new(gh: &Gh, dir: &Path, repo: &str) -> Issues {
        Issues {
            gh: gh.clone(),
            dir: dir.to_path_buf(),
            repo: repo.to_owned(),
        }
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }

    pub fn list(&self, search: &str) -> Result<Vec<Issue>, Error> {
        let limit = ISSUE_LIST_LIMIT.to_string();
        let args = [
            "issue",
            "list",
            "--repo",
            &self.repo,
            "--state",
            "open",
            "--search",
            search,
            "--limit",
            &limit,
            "--json",
            ISSUE_FIELDS,
        ];
        let shown = self.gh.run(&self.dir, &args)?;
        parse_issues(&format!("issue list --search {search}"), &shown)
    }

    pub fn view(&self, number: u64) -> Result<Issue, Error> {
        let number = number.to_string();
        let args = [
            "issue",
            "view",
            &number,
            "--repo",
            &self.repo,
            "--json",
            ISSUE_FIELDS,
        ];
        let shown = self.gh.run(&self.dir, &args)?;
        parse_issue(&format!("issue view {number}"), &shown)
    }

    pub fn comment(&self, number: u64, body: &str) -> Result<(), Error> {
        let words = self.comment_words(number, body);
        let args: Vec<&str> = words.iter().map(String::as_str).collect();
        self.gh.run(&self.dir, &args)?;
        Ok(())
    }

    pub fn close(&self, number: u64, comment: &str) -> Result<(), Error> {
        let words = self.close_words(number, comment);
        let args: Vec<&str> = words.iter().map(String::as_str).collect();
        self.gh.run(&self.dir, &args)?;
        Ok(())
    }

    pub fn outside(&self, issue: &Issue, kind: &str) -> Outside {
        let at = IssueRef {
            repo: self.repo.clone(),
            number: issue.number,
        };
        Outside {
            body: issue.body.clone(),
            payload: Some(serde_json::json!(at)),
            ..Outside::new(&at.key(), &issue.title, kind)
        }
    }

    pub fn view_step(&self, number: u64) -> Run {
        self.step(
            "issue-view",
            vec![
                String::from("issue"),
                String::from("view"),
                number.to_string(),
                String::from("--repo"),
                self.repo.clone(),
                String::from("--json"),
                String::from(ISSUE_FIELDS),
            ],
        )
    }

    pub fn comment_step(&self, number: u64, body: &str) -> Run {
        self.step("issue-comment", self.comment_words(number, body))
    }

    pub fn close_step(&self, number: u64, comment: &str) -> Run {
        self.step("issue-close", self.close_words(number, comment))
    }

    fn comment_words(&self, number: u64, body: &str) -> Vec<String> {
        vec![
            String::from("issue"),
            String::from("comment"),
            number.to_string(),
            String::from("--repo"),
            self.repo.clone(),
            String::from("--body"),
            body.to_owned(),
        ]
    }

    fn close_words(&self, number: u64, comment: &str) -> Vec<String> {
        vec![
            String::from("issue"),
            String::from("close"),
            number.to_string(),
            String::from("--repo"),
            self.repo.clone(),
            String::from("--comment"),
            comment.to_owned(),
        ]
    }

    fn step(&self, name: &str, args: Vec<String>) -> Run {
        let mut command = vec![self.gh.program.to_string_lossy().into_owned()];
        command.extend(args);
        Run {
            name: name.to_owned(),
            command,
            time_limit: ISSUE_COMMAND_LIMIT,
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        }
    }
}

pub fn parse_issue(asked: &str, shown: &str) -> Result<Issue, Error> {
    serde_json::from_str(shown).map_err(|error| Error::GhAnswer {
        asked: asked.to_owned(),
        answer: shown.to_owned(),
        why: error.to_string(),
    })
}

pub fn issue_in_output(asked: &str, output: &str) -> Result<Issue, Error> {
    let line = output
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with('{'))
        .unwrap_or(output);
    parse_issue(asked, line)
}

fn parse_issues(asked: &str, shown: &str) -> Result<Vec<Issue>, Error> {
    serde_json::from_str(shown).map_err(|error| Error::GhAnswer {
        asked: asked.to_owned(),
        answer: shown.to_owned(),
        why: error.to_string(),
    })
}
