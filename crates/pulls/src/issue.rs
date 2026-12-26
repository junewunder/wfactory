pub mod link;
pub mod shown;
pub mod tried;

use anyhow::{Context, bail};
use issue_reading::seen_even_without_its_links;
use serde::Deserialize;
use wf::Checkout;

use crate::issue::link::{Asked, Link};
use crate::issue::shown::IssueShown;
use crate::issue::tried::Tries;
use crate::reading::{Account, List, OF_THIS_CHECKOUT, OfRepository, Page, asked_of};

const ISSUE: &str = "query=query IssueOrPullRequest($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){issueOrPullRequest(number:$number){__typename \
    ...on PullRequest{url state} \
    ...on Issue{url \
    assignedActors(first:100){totalCount pageInfo{hasNextPage endCursor} nodes{__typename ...on Actor{login}}} \
    closedByPullRequestsReferences(first:100,includeClosedPrs:true){totalCount pageInfo{hasNextPage endCursor} nodes{id number title state isDraft url}}}}}}";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    issue_or_pull_request: Option<Numbered>,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Numbered {
    PullRequest {
        url: String,
        state: String,
    },
    #[serde(rename_all = "camelCase")]
    Issue {
        url: String,
        assigned_actors: Option<Page<Account>>,
        closed_by_pull_requests_references: Option<Page<LinkedPullRequest>>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedPullRequest {
    pub id: String,
    pub number: u64,
    pub title: String,
    pub state: String,
    pub is_draft: bool,
    pub url: String,
}

pub struct InHands {
    pub assigned: Option<List<Account>>,
    pub pull_requests: Option<List<LinkedPullRequest>>,
}

fn listed<T>(page: Option<Page<T>>) -> Option<List<T>> {
    page.map(|page| {
        let mut list = List::unread();
        list.takes(Some(page));
        list
    })
}

fn is_a_pull_request(at: &Link, state: &str, asked: &Asked) -> String {
    let place = match asked {
        Asked::Number(_) => String::new(),
        Asked::Link(_) => format!(" in a checkout of {}", at.repository()),
    };
    format!(
        "{} is a pull request, not an issue, and it is {}: ask the verb show with number {} (`{} show {}`){place}. {}",
        at.key(),
        state.to_lowercase(),
        at.number,
        crate::NAME,
        at.number,
        at.url()
    )
}

pub fn read(
    checkout: &Checkout<'_>,
    asked: &Asked,
    before: Option<usize>,
) -> anyhow::Result<IssueShown> {
    let number = asked.number();
    let gh = checkout.gh.asking_about("issue", [number]);
    let of = format!("number={number}");
    let given;
    let found: OfRepository<Option<Found>> = match asked {
        Asked::Number(_) => asked_of(
            &gh,
            checkout.root,
            ISSUE,
            &OF_THIS_CHECKOUT,
            &["-F", &of],
            &[],
        )?,
        Asked::Link(link) => {
            given = [
                format!("owner={}", link.owner),
                format!("name={}", link.name),
            ];
            let repository = ["-f", &given[0], "-f", &given[1]];
            asked_of(&gh, checkout.root, ISSUE, &repository, &["-F", &of], &[])?
        }
    };
    let found = found
        .repository
        .and_then(|found| found.issue_or_pull_request)
        .with_context(|| {
            format!("GitHub shows this account no issue or pull request with number {number}")
        })?;
    let (Numbered::PullRequest { url, .. } | Numbered::Issue { url, .. }) = &found;
    let at: Link = url
        .parse()
        .map_err(|_| anyhow::anyhow!("GitHub gave no link to #{number} that can be read"))?;
    if let Asked::Link(link) = asked
        && !link.host.eq_ignore_ascii_case(&at.host)
    {
        bail!(
            "the link is to {}, and this checkout is asked about at {}: ask in a checkout of {}",
            link.host,
            at.host,
            link.repository()
        );
    }
    let hands = match found {
        Numbered::PullRequest { state, .. } => bail!(is_a_pull_request(&at, &state, asked)),
        Numbered::Issue {
            assigned_actors,
            closed_by_pull_requests_references,
            ..
        } => InHands {
            assigned: listed(assigned_actors),
            pull_requests: listed(closed_by_pull_requests_references),
        },
    };
    let issue = at.issue();
    let seen =
        seen_even_without_its_links(&gh, checkout.root, &issue).map_err(anyhow::Error::msg)?;
    if seen.answer.number != at.number {
        bail!(
            "gh answered with issue {} when issue {} was asked for: ask again",
            seen.answer.number,
            at.number
        );
    }
    let ids: Vec<&str> = hands
        .pull_requests
        .iter()
        .flat_map(|list| &list.items)
        .map(|pull_request| pull_request.id.as_str())
        .collect();
    let trusted = gh.trusted(checkout.root, &ids)?;
    let is_open = seen.answer.state.eq_ignore_ascii_case("open");
    let tries = before
        .is_none()
        .then(|| Tries::read(checkout, &gh, &at, asked, is_open));
    Ok(IssueShown::of(at, seen, hands, &trusted, before, tries))
}
