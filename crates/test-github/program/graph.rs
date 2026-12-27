use crate::api;
use crate::github::GitHub;
use crate::held_issues;
use crate::json::{Json, null, number, object, text};
use crate::pull_request::PullRequest;
use crate::query::{Field, Pick, Query};
use crate::threads;
use crate::words::Words;
use crate::{Answer, Refused, says};

const PROJECT: &str = "o/r";
const MOST_ON_A_PAGE: usize = 100;
const PAGED_BY: [&str; 2] = ["first", "last"];
const FURTHER_PAGES: [&str; 2] = ["after", "before"];
const KINDS_OF_ACCOUNT: [&str; 5] = ["User", "Bot", "Mannequin", "Organization", "Team"];
const OTHER_KINDS: &[&str] = &[
    "Blob",
    "CheckRun",
    "Comment",
    "Commit",
    "Issue",
    "MergeQueueParameters",
    "PullRequest",
    "PullRequestParameters",
    "PullRequestReview",
    "PullRequestReviewThread",
    "RemovedFromMergeQueueEvent",
    "ReopenedEvent",
    "RequiredStatusChecksParameters",
    "StatusContext",
    "Tree",
];
const TAKES: &[(&str, &[&str])] = &[
    ("addComment", &["input"]),
    ("addPullRequestReviewThreadReply", &["input"]),
    ("isRequired", &["pullRequestNumber"]),
    ("issue", &["number"]),
    ("issueOrPullRequest", &["number"]),
    ("latestOpinionatedReviews", &["writersOnly"]),
    ("node", &["id"]),
    ("object", &["expression", "oid"]),
    ("pullRequest", &["number"]),
    (
        "pullRequests",
        &["baseRefName", "headRefName", "orderBy", "states"],
    ),
    ("ref", &["qualifiedName"]),
    ("repository", &["name", "owner"]),
    ("resolveReviewThread", &["input"]),
    ("reviews", &["states"]),
    ("search", &["query", "type"]),
    ("timelineItems", &["itemTypes"]),
];
const PULL_REQUEST_STATES: [&str; 3] = ["OPEN", "CLOSED", "MERGED"];

#[derive(Clone)]
pub enum Node<'a> {
    Value(Json),
    Many(Vec<Node<'a>>),
    Page(Vec<Node<'a>>),
    Thing(Thing<'a>),
}

#[derive(Clone)]
pub enum Thing<'a> {
    Query,
    Mutation,
    Repository,
    Owner,
    Branch(String),
    Commit(String),
    Tree(String),
    Blob(String),
    Issue(Json),
    PullRequest(PullRequest<'a>),
    Holding(&'static str, Vec<(&'static str, Node<'a>)>),
    Kept(String, Json),
}

fn value<'a>(text_of_it: impl Into<String>) -> Node<'a> {
    Node::Value(text(text_of_it))
}

fn word<'a>(word: impl ToString) -> Node<'a> {
    Node::Value(Json::Word(word.to_string()))
}

fn nothing<'a>() -> Node<'a> {
    Node::Value(null())
}

fn text_or_nothing<'a>(text: String) -> Node<'a> {
    match text.is_empty() {
        true => nothing(),
        false => value(text),
    }
}

fn holding<'a, const N: usize>(
    kind: &'static str,
    fields: [(&'static str, Node<'a>); N],
) -> Node<'a> {
    Node::Thing(Thing::Holding(kind, fields.into()))
}

fn kept<'a>(kind: &str, held: Json) -> Node<'a> {
    let kind = held.text_of("__typename").unwrap_or(kind).to_owned();
    Node::Thing(Thing::Kept(kind, held))
}

fn kept_list<'a>(kind: &str, list: Json) -> Node<'a> {
    let Json::List(items) = list else {
        return Node::Page(Vec::new());
    };
    Node::Page(items.into_iter().map(|item| kept(kind, item)).collect())
}

fn repository<'a>() -> Node<'a> {
    Node::Thing(Thing::Repository)
}

fn could_not_resolve(kind: &str, named: &str) -> Refused {
    Refused::because(format!("gh: Could not resolve to {kind} {named}."))
}

impl Thing<'_> {
    fn kind(&self) -> &str {
        match self {
            Thing::Query => "Query",
            Thing::Mutation => "Mutation",
            Thing::Repository => "Repository",
            Thing::Owner => "User",
            Thing::Branch(_) => "Ref",
            Thing::Commit(_) => "Commit",
            Thing::Tree(_) => "Tree",
            Thing::Blob(_) => "Blob",
            Thing::Issue(_) => "Issue",
            Thing::PullRequest(_) => "PullRequest",
            Thing::Holding(kind, _) => kind,
            Thing::Kept(kind, _) => kind,
        }
    }
}

struct Graph<'a> {
    github: &'a GitHub,
}

pub fn answers(github: &GitHub, words: &Words) -> Answer {
    let query = Query::read(words)?;
    let root = match query.changes {
        true => Thing::Mutation,
        false => Thing::Query,
    };
    let data = Graph { github }.shown(Node::Thing(root), &query.picks, "the query")?;
    says(object([("data", data)]).to_string())
}

impl<'a> Graph<'a> {
    fn shown(&self, node: Node<'a>, picks: &[Pick], named: &str) -> Answer<Json> {
        let thing = match node {
            Node::Thing(thing) => thing,
            Node::Value(value) if picks.is_empty() || value == null() => return Ok(value),
            Node::Many(nodes) => {
                let nodes = nodes.into_iter().map(|node| self.shown(node, picks, named));
                return Ok(Json::List(nodes.collect::<Answer<_>>()?));
            }
            _ => {
                return Err(Refused::does_not_know(&format!(
                    "a selection of parts of {named}"
                )));
            }
        };
        if picks.is_empty() {
            return Err(Refused::does_not_know(&format!(
                "{named} without a selection of its parts"
            )));
        }
        let mut shown = Vec::new();
        self.picks(&thing, picks, &mut shown)?;
        Ok(Json::Object(shown))
    }

    fn picks(&self, of: &Thing<'a>, picks: &[Pick], shown: &mut Vec<(String, Json)>) -> Answer {
        for pick in picks {
            match pick {
                Pick::Of { kind, picks } => {
                    let is_known = KINDS_OF_ACCOUNT.contains(&kind.as_str())
                        || OTHER_KINDS.contains(&kind.as_str());
                    if !is_known {
                        return Err(Refused::does_not_know(&format!("the kind {kind}")));
                    }
                    if of.kind() == kind {
                        self.picks(of, picks, shown)?;
                    }
                }
                Pick::Field(field) => {
                    let answer = self.field(of, field)?;
                    shown.push((field.shown_as.clone(), answer));
                }
            }
        }
        Ok(())
    }

    fn field(&self, of: &Thing<'a>, field: &Field) -> Answer<Json> {
        if field.name == "__typename" {
            return Ok(text(of.kind()));
        }
        let named = format!("{} of {}", field.name, of.kind());
        let node = self
            .part(of, field)?
            .ok_or_else(|| Refused::does_not_know(&named))?;
        let takes = TAKES.iter().find(|(name, _)| *name == field.name);
        let takes = takes.map_or(&[][..], |(_, takes)| takes);
        let is_a_page = matches!(node, Node::Page(_));
        for (name, _) in &field.given {
            let name = name.as_str();
            let is_of_a_page =
                is_a_page && (PAGED_BY.contains(&name) || FURTHER_PAGES.contains(&name));
            if !takes.contains(&name) && !is_of_a_page {
                return Err(Refused::does_not_know(&format!("{name} for {named}")));
            }
        }
        match node {
            Node::Page(nodes) => self.page(nodes, field, &named),
            node => self.shown(node, &field.picks, &named),
        }
    }

    fn page(&self, nodes: Vec<Node<'a>>, field: &Field, named: &str) -> Answer<Json> {
        if field.given("before").is_some() {
            return Err(Refused::does_not_know(&format!("a second page of {named}")));
        }
        let asked = PAGED_BY.iter().find_map(|way| {
            let most: usize = field.word(way).ok()?.parse().ok()?;
            Some((*way, most))
        });
        let Some((way, most)) = asked.filter(|(_, most)| (1..=MOST_ON_A_PAGE).contains(most))
        else {
            return Err(Refused::because(format!(
                "gh: You must provide a `first` or `last` value from 1 to {MOST_ON_A_PAGE} to properly paginate {named}"
            )));
        };
        let total = nodes.len();
        let skipped = match way {
            "last" => total.saturating_sub(most),
            _ => match field.given("after") {
                Some(cursor) => cursor
                    .plain()
                    .parse::<usize>()
                    .map_err(|_| Refused::does_not_know("this cursor"))?,
                None => 0,
            },
        };
        let available = if field.name == "search" {
            total.min(1000)
        } else {
            total
        };
        let more_follow = skipped + most < available;
        let mut shown = Vec::new();
        for pick in &field.picks {
            let Pick::Field(part) = pick else {
                return Err(Refused::does_not_know(&format!("a fragment on {named}")));
            };
            let count = if field.name == "search" {
                "issueCount"
            } else {
                "totalCount"
            };
            let known = ["nodes", "pageInfo", count];
            if !known.contains(&part.name.as_str()) || !part.given.is_empty() {
                return Err(Refused::does_not_know(&format!("{} of {named}", part.name)));
            }
            shown.push((part.shown_as.clone(), null()));
        }
        let picked = |name: &str| {
            field
                .picks
                .iter()
                .enumerate()
                .find_map(|(at, pick)| match pick {
                    Pick::Field(part) if part.name == name => Some((at, &part.picks)),
                    _ => None,
                })
        };
        if let Some((at, _)) = picked("totalCount").or_else(|| picked("issueCount")) {
            shown[at].1 = number(total as u64);
        }
        if let Some((at, picks)) = picked("pageInfo") {
            let info = holding(
                "PageInfo",
                [
                    ("hasNextPage", word(more_follow)),
                    ("hasPreviousPage", word(skipped > 0)),
                    (
                        "endCursor",
                        if more_follow {
                            value((skipped + most).to_string())
                        } else {
                            nothing()
                        },
                    ),
                    ("startCursor", nothing()),
                ],
            );
            shown[at].1 = self.shown(info, picks, "pageInfo")?;
        }
        if let Some((at, picks)) = picked("nodes") {
            let nodes = nodes.into_iter().skip(skipped).take(most);
            let nodes = nodes.map(|node| {
                if field.name == "search"
                    && let Node::Thing(Thing::PullRequest(one)) = &node
                    && one.has("indexed-head")
                {
                    let indexed = one.text("indexed-head")?;
                    let mut shown = self.shown(node, picks, named)?;
                    shown.set("headRefOid", text(indexed));
                    return Ok(shown);
                }
                self.shown(node, picks, named)
            });
            shown[at].1 = Json::List(nodes.collect::<Answer<_>>()?);
        }
        Ok(Json::Object(shown))
    }

    fn part(&self, of: &Thing<'a>, field: &Field) -> Answer<Option<Node<'a>>> {
        match of {
            Thing::Query => self.of_the_query(field),
            Thing::Mutation => self.change(field),
            Thing::Repository => self.of_the_repository(field),
            Thing::Owner => Ok(match field.name.as_str() {
                "login" => Some(value("o")),
                "repository" => {
                    field.word("name")?;
                    Some(nothing())
                }
                _ => None,
            }),
            Thing::Branch(branch) => self.of_a_branch(branch, field),
            Thing::Commit(commit) => self.of_a_commit(commit, field),
            Thing::Tree(tree) => self.of_a_tree(tree, field),
            Thing::Blob(blob) => Ok(match field.name.as_str() {
                "text" => Some(value(self.github.git_says(&["cat-file", "blob", blob])?)),
                "isTruncated" => Some(word(false)),
                _ => None,
            }),
            Thing::Issue(issue) => Ok(match field.name.as_str() {
                "repository" => Some(repository()),
                "timelineItems" => Some(Node::Page(Vec::new())),
                name => issue.get(name).cloned().map(Node::Value),
            }),
            Thing::PullRequest(pull_request) => self.of_a_pull_request(pull_request, field),
            Thing::Holding(_, fields) => Ok(fields
                .iter()
                .find(|(name, _)| *name == field.name)
                .map(|(_, node)| node.clone())),
            Thing::Kept(_, held) => Ok(held.get(&field.name).map(|part| match part {
                Json::List(_) => kept_list(&field.name, part.clone()),
                Json::Object(_) => kept(&field.name, part.clone()),
                part => Node::Value(part.clone()),
            })),
        }
    }

    fn of_the_query(&self, field: &Field) -> Answer<Option<Node<'a>>> {
        Ok(match field.name.as_str() {
            "viewer" => Some(kept("User", Json::read(&self.github.viewer()?)?)),
            "search" => Some(self.search(field)?),
            "repository" => {
                let named = format!("{}/{}", field.word("owner")?, field.word("name")?);
                if named != PROJECT {
                    let named = format!("with the name '{named}'");
                    return Err(could_not_resolve("a Repository", &named));
                }
                Some(repository())
            }
            "node" => {
                let id = field.word("id")?;
                let thread = threads::found(self.github, &id)?;
                let thread =
                    thread.ok_or_else(|| could_not_resolve("a node with the global id of", &id))?;
                Some(kept("PullRequestReviewThread", thread))
            }
            _ => None,
        })
    }

    fn change(&self, field: &Field) -> Answer<Option<Node<'a>>> {
        let input = field.given("input").cloned().unwrap_or_else(null);
        let takes: &[&str] = match field.name.as_str() {
            "addComment" => &["subjectId", "body"],
            "addPullRequestReviewThreadReply" => &["pullRequestReviewThreadId", "body"],
            "resolveReviewThread" => &["threadId"],
            _ => return Ok(None),
        };
        if let Json::Object(given) = &input
            && let Some((unknown, _)) = given.iter().find(|(name, _)| !takes.contains(&&**name))
        {
            let named = format!("{unknown} for {}", field.name);
            return Err(Refused::does_not_know(&named));
        }
        let given = |name: &str| input.text_of(name);
        match field.name.as_str() {
            "addComment" => threads::comments(self.github, given("subjectId")?, given("body")?)?,
            "addPullRequestReviewThreadReply" => {
                let thread = given("pullRequestReviewThreadId")?;
                threads::replies(self.github, thread, given("body")?)?;
            }
            _ => threads::resolves(self.github, given("threadId")?)?,
        }
        Ok(Some(holding("Payload", [("clientMutationId", nothing())])))
    }

    fn of_the_repository(&self, field: &Field) -> Answer<Option<Node<'a>>> {
        let github = self.github;
        Ok(Some(match field.name.as_str() {
            "id" => value("R_o_r"),
            "name" => value("r"),
            "nameWithOwner" => value(PROJECT),
            "url" => value(format!("https://github.test/{PROJECT}")),
            "mergeCommitAllowed" | "squashMergeAllowed" | "rebaseMergeAllowed" => word(true),
            "viewerPermission" => value(github.text_or("viewer-permission", "WRITE")?),
            "webCommitSignoffRequired" | "isPrivate" => word(false),
            "owner" => Node::Thing(Thing::Owner),
            "defaultBranchRef" => Node::Thing(Thing::Branch(String::from("main"))),
            "ref" => {
                let named = field.word("qualifiedName")?;
                match named.strip_prefix("refs/heads/") {
                    Some(branch) if github.commit_at(&named)?.is_some() => {
                        Node::Thing(Thing::Branch(branch.to_owned()))
                    }
                    _ => nothing(),
                }
            }
            "object" => {
                let named = field
                    .given("oid")
                    .or(field.given("expression"))
                    .map(Json::plain)
                    .ok_or_else(|| Refused::because("gh: object needs an oid or expression"))?;
                self.object(&named)?
            }
            "pullRequest" => {
                let number = field.word("number")?;
                let pull_request = PullRequest::new(github, &number);
                if !pull_request.is_there() {
                    let named = format!("with the number of {number}");
                    return Err(could_not_resolve("a PullRequest", &named));
                }
                Node::Thing(Thing::PullRequest(pull_request))
            }
            "issue" | "issueOrPullRequest" => {
                let number = field.word("number")?;
                match held_issues::numbered(github, &number)? {
                    Some(issue) => Node::Thing(Thing::Issue(issue)),
                    None => {
                        let named = format!("with the number of {number}");
                        return Err(could_not_resolve("an issue or pull request", &named));
                    }
                }
            }
            "pullRequests" => self.pull_requests(field)?,
            _ => return Ok(None),
        }))
    }

    fn object(&self, named: &str) -> Answer<Node<'a>> {
        let github = self.github;
        let Some((object, kind)) = github.object_and_its_kind(named)? else {
            return Ok(nothing());
        };
        Ok(Node::Thing(match kind.as_str() {
            "commit" => Thing::Commit(object),
            "tree" => Thing::Tree(object),
            "blob" => Thing::Blob(object),
            other => {
                return Err(Refused::does_not_know(&format!(
                    "an object that is a {other}"
                )));
            }
        }))
    }

    fn search(&self, field: &Field) -> Answer<Node<'a>> {
        let query = field.word("query")?;
        let terms: Vec<_> = query.split_whitespace().collect();
        let term = |prefix: &str| terms.iter().find_map(|part| part.strip_prefix(prefix));
        if field.word("type")? != "ISSUE"
            || term("repo:") != Some("{owner}/{repo}")
            || !terms.contains(&"is:pr")
        {
            return Err(Refused::does_not_know(&query));
        }
        if field.given("after").is_some() {
            self.github.refuses_as_told_in("refuse-next-page")?;
        }
        let mut found = Vec::new();
        for one in self.github.pull_requests()? {
            if !one.in_project()?
                || one.is_held()?
                || terms.contains(&"is:open") && !one.is_open()?
                || terms.contains(&"draft:false") && one.has("draft")
                || matches!(term("base:"), Some(base) if base.trim_matches('"') != one.base()?)
                || matches!(term("head:"), Some(head) if !one.branch()?.starts_with(head))
                || matches!(term("label:"), Some(label) if one.text("label")? != label)
                || matches!(term("created:>="), Some(since) if one.created()?.as_str() < since)
            {
                continue;
            }
            found.push(one);
        }
        found.sort_by_key(|one| one.number.parse::<u64>().ok());
        if !terms.contains(&"sort:created-asc") {
            found.reverse();
        }
        Ok(Node::Page(
            found
                .into_iter()
                .map(|one| Node::Thing(Thing::PullRequest(one)))
                .collect(),
        ))
    }

    fn pull_requests(&self, field: &Field) -> Answer<Node<'a>> {
        let states = match field.given("states") {
            Some(Json::List(states)) => states.clone(),
            Some(state) => vec![state.clone()],
            None => Vec::new(),
        };
        let mut unknown = states.iter().map(Json::plain);
        if let Some(state) = unknown.find(|state| !PULL_REQUEST_STATES.contains(&&**state)) {
            return Err(Refused::does_not_know(&format!(
                "the pull request state {state}"
            )));
        }
        let mut found = Vec::new();
        for one in self.github.pull_requests()? {
            if field.allows("states", &one.text("state")?)
                && field.allows("headRefName", &one.branch()?)
                && field.allows("baseRefName", &one.base()?)
            {
                found.push(one);
            }
        }
        found.sort_by_key(|one| std::cmp::Reverse(one.number.parse::<u64>().ok()));
        Ok(Node::Page(
            found
                .into_iter()
                .map(|one| Node::Thing(Thing::PullRequest(one)))
                .collect(),
        ))
    }

    fn of_a_branch(&self, branch: &str, field: &Field) -> Answer<Option<Node<'a>>> {
        Ok(Some(match field.name.as_str() {
            "name" => value(branch),
            "target" => match self.github.commit_at(&format!("refs/heads/{branch}"))? {
                Some(commit) => Node::Thing(Thing::Commit(commit)),
                None => nothing(),
            },
            "refUpdateRule" => nothing(),
            "rules" => Node::Page(Vec::new()),
            _ => return Ok(None),
        }))
    }

    fn of_a_commit(&self, commit: &str, field: &Field) -> Answer<Option<Node<'a>>> {
        let github = self.github;
        Ok(Some(match field.name.as_str() {
            "oid" => value(commit),
            "message" => value(github.git_says(&["log", "-1", "--format=%B", commit])?),
            "associatedPullRequests" => {
                let mut merged_as = github.pull_requests()?;
                merged_as.retain(|one| one.text("merge_commit").is_ok_and(|merge| merge == commit));
                let merged_as = merged_as.into_iter();
                let merged_as = merged_as.map(|one| Node::Thing(Thing::PullRequest(one)));
                Node::Page(merged_as.collect())
            }
            "statusCheckRollup" => {
                let checks = Json::read(&api::rollup(github, commit)?)?;
                let Json::List(checks) = checks else {
                    return Ok(None);
                };
                if checks.is_empty() {
                    return Ok(Some(nothing()));
                }
                let checks = checks.iter().enumerate();
                let checks = checks.map(|(at, check)| check_of(commit, at, check));
                holding(
                    "StatusCheckRollup",
                    [("contexts", Node::Page(checks.collect::<Answer<_>>()?))],
                )
            }
            _ => return Ok(None),
        }))
    }

    fn of_a_tree(&self, tree: &str, field: &Field) -> Answer<Option<Node<'a>>> {
        if field.name != "entries" {
            return Ok(None);
        }
        let listed = self.github.git_says(&["ls-tree", tree])?;
        let mut entries = Vec::new();
        for line in listed.lines() {
            let (about, name) = line.split_once('\t').unwrap_or_default();
            let kind = about.split(' ').nth(1).unwrap_or_default();
            let entry = holding("TreeEntry", [("name", value(name)), ("type", value(kind))]);
            entries.push(entry);
        }
        Ok(Some(Node::Many(entries)))
    }

    fn of_a_pull_request(&self, one: &PullRequest<'a>, field: &Field) -> Answer<Option<Node<'a>>> {
        Ok(Some(match field.name.as_str() {
            "id" => value(format!("PR_wf_{}", one.number)),
            "number" => word(&one.number),
            "url" => value(one.url()?),
            "title" => value(one.text("title")?),
            "body" => value(one.text("body")?),
            "state" => value(one.text("state")?),
            "isDraft" => word(one.has("draft")),
            "isCrossRepository" => word(one.is_from_a_fork()),
            "isInMergeQueue" => word(one.has("queued")),
            "mergeQueueEntry" if one.has("queued") => holding(
                "MergeQueueEntry",
                [(
                    "headCommit",
                    Node::Thing(Thing::Commit(one.text("queued")?)),
                )],
            ),
            "mergeQueueEntry" => nothing(),
            "timelineItems" if field.allows("itemTypes", "REMOVED_FROM_MERGE_QUEUE_EVENT") => {
                kept_list(
                    "RemovedFromMergeQueueEvent",
                    Json::read(&one.list("removals")?)?,
                )
            }
            "autoMergeRequest" => nothing(),
            "mergeable" => value(one.mergeable()?),
            "mergeStateStatus" => value(one.merge_state()?),
            "reviewDecision" => text_or_nothing(one.review_decision()?),
            "headRefName" => value(one.branch()?),
            "headRefOid" => value(one.head_once_merged()?),
            "baseRefName" => value(one.base()?),
            "baseRef" => Node::Thing(Thing::Branch(one.base()?)),
            "headRepository" if one.is_from_a_fork() => holding(
                "Repository",
                [("nameWithOwner", value(format!("{}/r", one.head_owner()?)))],
            ),
            "headRepository" => repository(),
            "viewerDidAuthor" => {
                let viewer = Json::read(&self.github.viewer()?)?;
                word(viewer.text_of("login")? == one.author()?)
            }
            "author" => {
                let author = object([("login", text(one.author()?))]);
                kept("User", author)
            }
            "createdAt" => value(one.created()?),
            "mergedAt" => text_or_nothing(one.text("merged_at")?),
            "mergeCommit" => match one.text("merge_commit")? {
                none if none.is_empty() => nothing(),
                merge => Node::Thing(Thing::Commit(merge)),
            },
            "closingIssuesReferences" => {
                let body = one.text("body")?;
                let closed = held_issues::named_in(self.github, &body)?;
                let closed = closed.into_iter().map(|(_, issue)| issue);
                let closed = closed.map(|issue| Node::Thing(Thing::Issue(issue)));
                Node::Page(closed.collect())
            }
            "reviewRequests" => {
                let Json::List(asked) = Json::read(&one.list("review_requests")?)? else {
                    return Ok(None);
                };
                let asked = asked.into_iter().map(|reviewer| {
                    let reviewer = kept("User", reviewer);
                    holding("ReviewRequest", [("requestedReviewer", reviewer)])
                });
                Node::Page(asked.collect())
            }
            "reviews" | "latestReviews" | "latestOpinionatedReviews" => {
                let Json::List(mut reviews) = Json::read(&one.list("reviews")?)? else {
                    return Ok(None);
                };
                if field.name == "reviews" && field.allows("states", "COMMENTED") {
                    reviews.retain(|review| review.get(threads::URL).is_some());
                    reviews.extend(threads::kept_apart(self.github, one, "reviews")?);
                }
                reviews.retain(|review| {
                    let state = review.text_of("state").unwrap_or_default();
                    field.allows("states", state)
                });
                kept_list("PullRequestReview", Json::List(reviews))
            }
            "reviewThreads" => {
                let Json::List(mut threads) = Json::read(&one.list(threads::FILE)?)? else {
                    return Ok(None);
                };
                threads.extend(threads::kept_apart(self.github, one, threads::FILE)?);
                kept_list("PullRequestReviewThread", Json::List(threads))
            }
            "comments" => {
                let comments = threads::plain_comments(self.github, one)?;
                kept_list("IssueComment", Json::List(comments))
            }
            "commits" if field.given("last").is_some_and(|last| last.is_number("1")) => {
                let commit = Node::Thing(Thing::Commit(one.head_once_merged()?));
                Node::Page(vec![holding("PullRequestCommit", [("commit", commit)])])
            }
            "commits" => {
                let range = format!("{}..{}", self.github.main()?, one.head_once_merged()?);
                let listed = self.github.git_says(&["rev-list", "--reverse", &range])?;
                let commits = listed.lines().map(|commit| {
                    let commit = Node::Thing(Thing::Commit(commit.to_owned()));
                    holding("PullRequestCommit", [("commit", commit)])
                });
                Node::Page(commits.collect())
            }
            _ => return Ok(None),
        }))
    }
}

fn check_of<'a>(commit: &str, at: usize, check: &Json) -> Answer<Node<'a>> {
    let id = value(format!("CHECK_wf_{commit}_{at}"));
    let given = |name: &str| Node::Value(check.get(name).cloned().unwrap_or_else(null));
    if check.text_of("__typename")? == "StatusContext" {
        return Ok(holding(
            "StatusContext",
            [
                ("id", id),
                ("context", given("context")),
                ("state", given("state")),
                ("targetUrl", given("targetUrl")),
                ("createdAt", given("startedAt")),
                ("isRequired", word(false)),
            ],
        ));
    }
    let app = holding("App", [("slug", value("github-actions"))]);
    let workflow = holding("Workflow", [("name", given("workflowName"))]);
    let run = holding(
        "WorkflowRun",
        [("event", value("pull_request")), ("workflow", workflow)],
    );
    let suite = holding("CheckSuite", [("app", app), ("workflowRun", run)]);
    Ok(holding(
        "CheckRun",
        [
            ("id", id),
            ("name", given("name")),
            ("status", given("status")),
            ("conclusion", given("conclusion")),
            ("startedAt", given("startedAt")),
            ("detailsUrl", given("detailsUrl")),
            ("isRequired", word(false)),
            ("checkSuite", suite),
        ],
    ))
}
