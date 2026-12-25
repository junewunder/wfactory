use std::fmt::{Display, Formatter};

use serde::Deserialize;

use crate::{Issues, TakeFailed, issue_queue::ASKED_AT_ONCE};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundClosed {
    pub number: u64,
    pub reason: Option<String>,
    pub by: Option<ClosedBy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClosedBy {
    PullRequest(u64),
    AnotherRepository,
}

impl Display for FoundClosed {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "closed")?;
        if let Some(reason) = &self.reason {
            write!(f, " as {}", reason.to_lowercase().replace('_', " "))?;
        }
        match &self.by {
            Some(ClosedBy::PullRequest(number)) => write!(f, ", by pull request #{number}"),
            Some(ClosedBy::AnotherRepository) => {
                write!(f, ", by a pull request in another repository")
            }
            None => Ok(()),
        }
    }
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<Option<T>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stands {
    number: u64,
    state: String,
    state_reason: Option<String>,
    timeline_items: Nodes<Closing>,
}

#[derive(Deserialize)]
struct Closing {
    closer: Option<Closer>,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Closer {
    PullRequest(PullRequest),
    Commit {
        #[serde(rename = "associatedPullRequests")]
        pull_requests: Nodes<PullRequest>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct PullRequest {
    number: u64,
    state: String,
    repository: Repository,
}

#[derive(Deserialize)]
struct Repository {
    #[serde(rename = "nameWithOwner")]
    name: String,
}

impl Closer {
    fn pull_request(self) -> Option<PullRequest> {
        match self {
            Closer::PullRequest(pull_request) => Some(pull_request),
            Closer::Commit { pull_requests } => pull_requests
                .nodes
                .into_iter()
                .flatten()
                .find(|pull_request| pull_request.state == "MERGED"),
            Closer::Other => None,
        }
    }
}

impl Stands {
    fn closed_in(self, repo: &str) -> Option<FoundClosed> {
        if self.state != "CLOSED" {
            return None;
        }
        let closing = self.timeline_items.nodes.into_iter().flatten().last();
        let by = closing.and_then(|closing| closing.closer?.pull_request());
        Some(FoundClosed {
            number: self.number,
            reason: self.state_reason,
            by: by.map(|by| {
                if by.repository.name.eq_ignore_ascii_case(repo) {
                    ClosedBy::PullRequest(by.number)
                } else {
                    ClosedBy::AnotherRepository
                }
            }),
        })
    }
}

fn parse(raw: &str, repo: &str, numbers: &[u64]) -> Result<Vec<FoundClosed>, String> {
    let mut data: serde_json::Value =
        serde_json::from_str(raw).map_err(|error| format!("GitHub issue states: {error}"))?;
    if !data["errors"].is_null() {
        return Err(format!("GitHub issue states: {}", data["errors"]));
    }
    let mut closed = Vec::new();
    for &number in numbers {
        let issue = data["data"]["repository"][format!("i{number}")].take();
        let stands: Stands = serde_json::from_value(issue)
            .map_err(|error| format!("cannot read the state of #{number}: {error}"))?;
        if stands.number != number {
            return Err(format!(
                "GitHub answered with #{} when asked for the state of #{number}",
                stands.number
            ));
        }
        closed.extend(stands.closed_in(repo));
    }
    Ok(closed)
}

impl Issues {
    pub fn closed_among(&self, numbers: &[u64]) -> Result<Vec<FoundClosed>, TakeFailed> {
        let mut closed = Vec::new();
        for batch in numbers.chunks(ASKED_AT_ONCE) {
            self.each_closed(batch, &mut closed)?;
        }
        Ok(closed)
    }

    fn each_closed(
        &self,
        numbers: &[u64],
        closed: &mut Vec<FoundClosed>,
    ) -> Result<(), TakeFailed> {
        match (self.read_states(numbers), numbers) {
            (Ok(found), _) => closed.extend(found),
            (Err(TakeFailed::Tracker(why) | TakeFailed::GithubCall(why)), [number]) => {
                tracing::warn!(
                    name: "issue.state_unread",
                    issue = number,
                    why,
                    "issue.state_unread"
                );
            }
            (Err(TakeFailed::Tracker(_) | TakeFailed::GithubCall(_)), _) => {
                let (first, rest) = numbers.split_at(numbers.len() / 2);
                self.each_closed(first, closed)?;
                self.each_closed(rest, closed)?;
            }
            (Err(error), _) => return Err(error),
        }
        Ok(())
    }

    fn read_states(&self, numbers: &[u64]) -> Result<Vec<FoundClosed>, TakeFailed> {
        let (owner, name) = self
            .repo()
            .split_once('/')
            .ok_or_else(|| "expected owner/repo".to_owned())?;
        const PULL_REQUEST: &str = "number state repository{nameWithOwner}";
        let fields: String = numbers
            .iter()
            .map(|number| {
                format!(
                    "i{number}:issue(number:{number}){{number state stateReason \
                    timelineItems(itemTypes:[CLOSED_EVENT],last:1){{nodes{{... on ClosedEvent{{closer{{__typename \
                    ... on PullRequest{{{PULL_REQUEST}}} \
                    ... on Commit{{associatedPullRequests(first:10){{nodes{{{PULL_REQUEST}}}}}}}}}}}}}}}}} "
                )
            })
            .collect();
        let query = format!(
            "query=query IssueStates($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{fields}}}}}"
        );
        let owner = format!("owner={owner}");
        let name = format!("name={name}");
        let raw = self
            .gh
            .impatient()
            .asking_about("issue", numbers.iter().copied())
            .run(
                &self.dir,
                &["api", "graphql", "-f", &query, "-f", &owner, "-f", &name],
            )
            .map_err(crate::Error::from)?;
        Ok(parse(&raw, self.repo(), numbers)?)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::parse;

    #[test]
    fn a_closed_issue_names_the_pull_request_that_closed_it_and_an_open_one_is_not_closed() {
        let pull_request = |number: u64, state: &str, repo: &str| {
            json!({
                "__typename": "PullRequest", "number": number, "state": state,
                "repository": {"nameWithOwner": repo}
            })
        };
        let closers = [
            pull_request(20, "MERGED", "O/R"),
            json!({"__typename": "Commit", "associatedPullRequests": {"nodes": [
                pull_request(21, "OPEN", "o/r"), pull_request(22, "MERGED", "o/r"),
            ]}}),
            pull_request(23, "MERGED", "hidden/name"),
            json!({"__typename": "ProjectV2"}),
            json!(null),
        ];
        let issue = |number: usize, state: &str, reason: &str, closer: &serde_json::Value| {
            json!({
                "number": number, "state": state, "stateReason": reason,
                "timelineItems": {"nodes": [{"closer": closer}]}
            })
        };
        let mut issues = serde_json::Map::new();
        for (at, closer) in closers.iter().enumerate() {
            issues.insert(format!("i{at}"), issue(at, "CLOSED", "NOT_PLANNED", closer));
        }
        issues.insert("i5".into(), issue(5, "OPEN", "REOPENED", &closers[0]));
        let answer = json!({"data": {"repository": issues}}).to_string();
        let said: Vec<String> = parse(&answer, "o/r", &[0, 1, 2, 3, 4, 5])
            .unwrap()
            .iter()
            .map(|found| format!("#{} {found}", found.number))
            .collect();
        assert_eq!(
            said,
            [
                "#0 closed as not planned, by pull request #20",
                "#1 closed as not planned, by pull request #22",
                "#2 closed as not planned, by a pull request in another repository",
                "#3 closed as not planned",
                "#4 closed as not planned",
            ]
        );
        parse(&answer, "o/r", &[6]).expect_err("an issue GitHub left out is not closed");
    }
}
