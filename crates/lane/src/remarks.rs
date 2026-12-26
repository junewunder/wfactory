use std::path::Path;

use jiff::Timestamp;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::{Error, Gh};

const NEXT_PAGE: &str = "pageInfo{hasNextPage endCursor}";
const AUTHOR: &str = "author{login __typename}";
const SENT_REVIEWS: &str = "states:[APPROVED,CHANGES_REQUESTED,COMMENTED,DISMISSED]";
const NOT_SENT_YET: &str = "PENDING";
const ABOUT_A_FILE: &str = "FILE";
const AN_APP: &str = "Bot";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remarks {
    pub heard: Vec<Remark>,
    pub left_out: Vec<RemarkPlace>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remark {
    pub id: String,
    pub url: String,
    pub author: Option<RemarkAuthor>,
    pub at: Timestamp,
    pub text: String,
    pub place: RemarkPlace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemarkAuthor {
    pub login: String,
    pub is_an_app: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemarkPlace {
    Review,
    PlainComment,
    Thread(RemarkThread),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemarkThread {
    pub id: String,
    pub path: String,
    pub line: Option<u64>,
    pub is_resolved: bool,
    pub is_outdated: bool,
}

impl RemarkPlace {
    pub fn thread(&self) -> Option<&RemarkThread> {
        match self {
            RemarkPlace::Thread(thread) => Some(thread),
            RemarkPlace::Review | RemarkPlace::PlainComment => None,
        }
    }
}

#[derive(Deserialize)]
struct Answered<T> {
    data: T,
}

#[derive(Deserialize)]
struct OfRepository {
    repository: OfPullRequest,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfPullRequest {
    pull_request: Said,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Said {
    reviews: Page<Written>,
    comments: Page<Written>,
    review_threads: Page<ThreadSaid>,
}

#[derive(Deserialize)]
struct OfThread {
    node: MoreOfThread,
}

#[derive(Deserialize)]
struct MoreOfThread {
    comments: Page<Written>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page<T> {
    page_info: PageInfo,
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Written {
    id: String,
    url: String,
    body: String,
    created_at: Timestamp,
    author: Option<Account>,
    state: Option<String>,
}

#[derive(Deserialize)]
struct Account {
    login: String,
    #[serde(rename = "__typename")]
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadSaid {
    id: String,
    is_resolved: bool,
    is_outdated: bool,
    path: String,
    line: Option<u64>,
    original_line: Option<u64>,
    subject_type: String,
    comments: Page<Written>,
}

impl ThreadSaid {
    fn thread(&self) -> RemarkThread {
        let line = self.line.or(self.original_line);
        RemarkThread {
            id: self.id.clone(),
            path: self.path.clone(),
            line: line.filter(|_| self.subject_type != ABOUT_A_FILE),
            is_resolved: self.is_resolved,
            is_outdated: self.is_outdated,
        }
    }
}

impl Written {
    fn is_sent(&self) -> bool {
        self.state.as_deref() != Some(NOT_SENT_YET)
    }

    fn at(self, place: RemarkPlace) -> Remark {
        Remark {
            id: self.id,
            url: self.url,
            author: self.author.map(|account| RemarkAuthor {
                is_an_app: account.kind == AN_APP,
                login: account.login,
            }),
            at: self.created_at,
            text: self.body,
            place,
        }
    }
}

struct List<T> {
    items: Vec<T>,
    after: Option<String>,
    is_whole: bool,
}

impl<T> List<T> {
    fn unread() -> List<T> {
        List {
            items: Vec::new(),
            after: None,
            is_whole: false,
        }
    }

    fn takes(&mut self, page: Page<T>) -> Result<(), &'static str> {
        if self.is_whole {
            return Ok(());
        }
        self.items.extend(page.nodes);
        self.is_whole = !page.page_info.has_next_page;
        let next = page.page_info.end_cursor;
        if !self.is_whole && (next.is_none() || next == self.after) {
            return Err("it says that more follows, and not where that starts");
        }
        self.after = next;
        Ok(())
    }

    fn cursor(&self, variable: &str) -> Option<String> {
        self.after
            .as_ref()
            .map(|after| format!("{variable}={after}"))
    }
}

struct Reading<'a> {
    gh: Gh,
    dir: &'a Path,
    number: u64,
}

impl Reading<'_> {
    fn not_as_asked(&self, answer: &str, why: impl ToString) -> Error {
        Error::GhAnswer {
            asked: format!("the remarks on pull request {}", self.number),
            answer: self.gh.answer_in_an_error(answer),
            why: why.to_string(),
        }
    }

    fn page<T: DeserializeOwned>(
        &self,
        query: &str,
        variables: &[&str],
        cursors: &[Option<String>],
        take: impl FnOnce(T) -> Result<(), &'static str>,
    ) -> Result<(), Error> {
        let mut args = vec!["api", "graphql", "-f", query];
        args.extend(variables);
        let cursors = cursors.iter().flatten();
        args.extend(cursors.flat_map(|cursor| ["-f", cursor.as_str()]));
        let answer = self.gh.run(self.dir, &args)?;
        let answered: Answered<T> =
            serde_json::from_str(&answer).map_err(|error| self.not_as_asked(&answer, error))?;
        take(answered.data).map_err(|why| self.not_as_asked(&answer, why))
    }

    fn rest_of(&self, said: ThreadSaid) -> Result<Vec<Remark>, Error> {
        let place = RemarkPlace::Thread(said.thread());
        let mut comments = List::unread();
        comments
            .takes(said.comments)
            .map_err(|why| self.not_as_asked("", why))?;
        let query = format!(
            "query=query RemarksOfThread($thread:ID!,$comments:String){{node(id:$thread){{... on PullRequestReviewThread{{{}}}}}}}",
            comments_of_a_thread("after:$comments")
        );
        let thread = format!("thread={}", said.id);
        while !comments.is_whole {
            let cursors = [comments.cursor("comments")];
            self.page(&query, &["-f", &thread], &cursors, |more: OfThread| {
                comments.takes(more.node.comments)
            })?;
        }
        Ok(comments
            .items
            .into_iter()
            .filter(Written::is_sent)
            .map(|comment| comment.at(place.clone()))
            .collect())
    }

    fn everything_said(&self) -> Result<Vec<Remark>, Error> {
        let query = format!(
            "query=query Remarks($owner:String!,$name:String!,$number:Int!,$reviews:String,$comments:String,$threads:String){{\
             repository(owner:$owner,name:$name){{pullRequest(number:$number){{\
             reviews(first:100,after:$reviews,{SENT_REVIEWS}){{{NEXT_PAGE} nodes{{id url body createdAt:submittedAt {AUTHOR}}}}} \
             comments(first:100,after:$comments){{{NEXT_PAGE} nodes{{id url body createdAt {AUTHOR}}}}} \
             reviewThreads(first:100,after:$threads){{{NEXT_PAGE} nodes{{id isResolved isOutdated path line originalLine subjectType {}}}}}}}}}}}",
            comments_of_a_thread("")
        );
        let number = format!("number={}", self.number);
        let of = ["-F", "owner={owner}", "-F", "name={repo}", "-F", &number];
        let (mut reviews, mut comments) = (List::unread(), List::unread());
        let mut threads = List::unread();
        while !(reviews.is_whole && comments.is_whole && threads.is_whole) {
            let cursors = [
                reviews.cursor("reviews"),
                comments.cursor("comments"),
                threads.cursor("threads"),
            ];
            self.page(&query, &of, &cursors, |page: OfRepository| {
                let said = page.repository.pull_request;
                reviews.takes(said.reviews)?;
                comments.takes(said.comments)?;
                threads.takes(said.review_threads)
            })?;
        }
        let reviews = reviews
            .items
            .into_iter()
            .filter(|review| !review.body.trim().is_empty())
            .map(|review| review.at(RemarkPlace::Review));
        let comments = comments
            .items
            .into_iter()
            .map(|comment| comment.at(RemarkPlace::PlainComment));
        let mut said: Vec<Remark> = reviews.chain(comments).collect();
        for thread in threads.items {
            said.extend(self.rest_of(thread)?);
        }
        Ok(said)
    }
}

fn comments_of_a_thread(after: &str) -> String {
    format!(
        "comments(first:100 {after}){{{NEXT_PAGE} nodes{{id url body createdAt state {AUTHOR}}}}}"
    )
}

pub fn remarks(gh: &Gh, dir: &Path, number: u64) -> Result<Remarks, Error> {
    let reading = Reading {
        gh: gh.asking_about("pr", [number]),
        dir,
        number,
    };
    let said = reading.everything_said()?;
    let ids: Vec<&str> = said.iter().map(|remark| remark.id.as_str()).collect();
    let trusted = reading.gh.trusted(dir, &ids)?;
    let (heard, left_out): (Vec<Remark>, Vec<Remark>) = said
        .into_iter()
        .partition(|remark| trusted.comment(&remark.id));
    Ok(Remarks {
        heard,
        left_out: left_out.into_iter().map(|remark| remark.place).collect(),
    })
}
