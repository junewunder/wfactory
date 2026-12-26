use std::path::Path;

use jiff::Timestamp;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::{Error, Gh, IssueRef, WordsFrom};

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
    pub edited_at: Option<Timestamp>,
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
    pub path_if_its_names_are_read: Option<String>,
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

    fn without_the_path(self) -> RemarkPlace {
        match self {
            RemarkPlace::Thread(thread) => RemarkPlace::Thread(RemarkThread {
                path_if_its_names_are_read: None,
                ..thread
            }),
            place => place,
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
    id: String,
    is_cross_repository: bool,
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
    last_edited_at: Option<Timestamp>,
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
            path_if_its_names_are_read: Some(self.path.clone()),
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
            edited_at: self.last_edited_at,
            text: self.body,
            place,
        }
    }
}

struct EverythingSaid {
    remarks: Vec<Remark>,
    id_unless_from_another_repository: Option<String>,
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

const OF_THIS_CHECKOUT: [&str; 4] = ["-F", "owner={owner}", "-F", "name={repo}"];

struct Reading<'a> {
    gh: Gh,
    dir: &'a Path,
    number: u64,
    repository: Vec<String>,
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

    fn everything_said(&self) -> Result<EverythingSaid, Error> {
        let query = format!(
            "query=query Remarks($owner:String!,$name:String!,$number:Int!,$reviews:String,$comments:String,$threads:String){{\
             repository(owner:$owner,name:$name){{pullRequest(number:$number){{id isCrossRepository \
             reviews(first:100,after:$reviews,{SENT_REVIEWS}){{{NEXT_PAGE} nodes{{id url body createdAt:submittedAt lastEditedAt {AUTHOR}}}}} \
             comments(first:100,after:$comments){{{NEXT_PAGE} nodes{{id url body createdAt lastEditedAt {AUTHOR}}}}} \
             reviewThreads(first:100,after:$threads){{{NEXT_PAGE} nodes{{id isResolved isOutdated path line originalLine subjectType {}}}}}}}}}}}",
            comments_of_a_thread("")
        );
        let number = format!("number={}", self.number);
        let mut of: Vec<&str> = self.repository.iter().map(String::as_str).collect();
        of.extend(["-F", &number]);
        let (mut reviews, mut comments) = (List::unread(), List::unread());
        let mut threads = List::unread();
        let mut id_unless_from_another_repository = None;
        while !(reviews.is_whole && comments.is_whole && threads.is_whole) {
            let cursors = [
                reviews.cursor("reviews"),
                comments.cursor("comments"),
                threads.cursor("threads"),
            ];
            self.page(&query, &of, &cursors, |page: OfRepository| {
                let said = page.repository.pull_request;
                id_unless_from_another_repository = (!said.is_cross_repository).then_some(said.id);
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
        Ok(EverythingSaid {
            remarks: said,
            id_unless_from_another_repository,
        })
    }
}

fn comments_of_a_thread(after: &str) -> String {
    format!(
        "comments(first:100 {after}){{{NEXT_PAGE} nodes{{id url body createdAt lastEditedAt state {AUTHOR}}}}}"
    )
}

pub fn remarks(gh: &Gh, dir: &Path, number: u64) -> Result<Remarks, Error> {
    let repository = OF_THIS_CHECKOUT.map(String::from).to_vec();
    remarks_in(gh, dir, number, repository)
}

pub fn remarks_of(gh: &Gh, dir: &Path, pull_request: &IssueRef) -> Result<Remarks, Error> {
    let (owner, name) = pull_request
        .repo
        .split_once('/')
        .unwrap_or(("", &pull_request.repo));
    let repository = vec![
        String::from("-f"),
        format!("owner={owner}"),
        String::from("-f"),
        format!("name={name}"),
    ];
    remarks_in(gh, dir, pull_request.number, repository)
}

fn remarks_in(gh: &Gh, dir: &Path, number: u64, repository: Vec<String>) -> Result<Remarks, Error> {
    let reading = Reading {
        gh: gh.asking_about("pr", [number]),
        dir,
        number,
        repository,
    };
    let EverythingSaid {
        remarks: mut said,
        id_unless_from_another_repository: pull_request,
    } = reading.everything_said()?;
    if said.is_empty() {
        return Ok(Remarks {
            heard: Vec::new(),
            left_out: Vec::new(),
        });
    }
    let ids = said.iter().map(|remark| &remark.id).chain(&pull_request);
    let ids: Vec<&str> = ids.map(String::as_str).collect();
    let trusted = reading.gh.trusted(dir, &ids)?;
    let names_are_read = gh.words_from == WordsFrom::Everyone
        || pull_request.is_some_and(|pull_request| trusted.text(&pull_request));
    if !names_are_read {
        said = said
            .into_iter()
            .map(|remark| Remark {
                place: remark.place.without_the_path(),
                ..remark
            })
            .collect();
    }
    let (heard, left_out): (Vec<Remark>, Vec<Remark>) = said
        .into_iter()
        .partition(|remark| trusted.comment(&remark.id));
    Ok(Remarks {
        heard,
        left_out: left_out.into_iter().map(|remark| remark.place).collect(),
    })
}
