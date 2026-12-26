use lane::{Gh, IssueRef, issues_named_in, remarks_of};
use serde::{Deserialize, Serialize};
use wf::{Checkout, Timestamp};

use crate::discussion::{Discussion, Who};
use crate::issue::link::Link;
use crate::issue::tried::{LEAST_OF_A_TEXT, MOST_LISTED, Text, listed};
use crate::reading::{Account, List, MOST_PAGES, Nodes, OfRepository, Page, asked_of};
use crate::rules::Known;
use crate::text::one_line;
use crate::verbs::remarks::{OpenRemark, SOMEONE, remarks_counted};

const MOST_LOOKED_UP: usize = 3;
const LEAST_OF_LAST_WORDS: usize = 1024;
const NAMED_IN_ITS_LAST_WORDS: &str = "its last words name it";
const MERGED: &str = "MERGED";
const CLOSED: &str = "CLOSED";
const NO_SUCH_NUMBER: &str = "Could not resolve to an issue or pull request";

const TRIES: &str = "query=query EarlierTries($owner:String!,$name:String!,$number:Int!,$after:String){\
    viewer{__typename login} repository(owner:$owner,name:$name){issue(number:$number){\
    closedByPullRequestsReferences(first:100,includeClosedPrs:true){totalCount pageInfo{hasNextPage endCursor} nodes{...Tried}} \
    timelineItems(first:50,after:$after,itemTypes:[CROSS_REFERENCED_EVENT]){totalCount pageInfo{hasNextPage endCursor} nodes{...on CrossReferencedEvent{source{__typename ...on PullRequest{...Tried}}}}}}}} \
    fragment Tried on PullRequest{id number title url state createdAt closedAt mergedAt baseRefName headRefName headRefOid author{__typename login} \
    closings:timelineItems(itemTypes:[CLOSED_EVENT],last:1){nodes{...on ClosedEvent{actor{__typename login}}}} \
    namedBy:timelineItems(itemTypes:[CROSS_REFERENCED_EVENT],last:20){nodes{...on CrossReferencedEvent{source{__typename ...on PullRequest{number url state mergedAt}}}}}}";

const NAMED: &str = "query=query NamedInLastWords($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){issueOrPullRequest(number:$number){__typename ...on PullRequest{number url state mergedAt}}}}";

#[derive(Deserialize)]
struct Answer {
    viewer: Account,
    repository: OfIssue,
}

#[derive(Deserialize)]
struct OfIssue {
    issue: Behind,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Behind {
    closed_by_pull_requests_references: Page<Raw>,
    timeline_items: Page<Naming<Box<Raw>>>,
}

#[derive(Deserialize)]
struct Naming<T> {
    source: Option<Source<T>>,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Source<T> {
    PullRequest(T),
    #[serde(other)]
    Other,
}

impl<T> Source<T> {
    fn pull_request(self) -> Option<T> {
        match self {
            Source::PullRequest(pull_request) => Some(pull_request),
            Source::Other => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Raw {
    id: String,
    number: u64,
    title: String,
    url: String,
    state: String,
    created_at: Timestamp,
    closed_at: Option<Timestamp>,
    merged_at: Option<Timestamp>,
    base_ref_name: String,
    head_ref_name: String,
    head_ref_oid: String,
    author: Option<Account>,
    closings: Nodes<Closing>,
    named_by: Nodes<Naming<Brief>>,
}

#[derive(Deserialize)]
struct Closing {
    actor: Option<Account>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Brief {
    number: u64,
    url: String,
    state: String,
    merged_at: Option<Timestamp>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Looked {
    issue_or_pull_request: Option<Source<Brief>>,
}

impl Raw {
    fn brief(&self) -> Brief {
        Brief {
            number: self.number,
            url: self.url.clone(),
            state: self.state.clone(),
            merged_at: self.merged_at,
        }
    }
}

struct NamesIt {
    raw: Raw,
    is_linked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub name: String,
    pub branch: String,
    pub commit: String,
    pub merged_into: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastWords {
    pub by: Option<String>,
    pub at: Timestamp,
    pub url: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergedOne {
    pub name: String,
    pub url: String,
    pub merged_at: Timestamp,
    pub title: Option<String>,
    pub why_named: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SaidOnIt {
    pub last_words: Vec<LastWords>,
    pub open_remarks: Vec<OpenRemark>,
    pub left_out: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClosedUnmerged {
    pub name: String,
    pub url: String,
    pub closed_at: Option<Timestamp>,
    pub only_names_the_issue: bool,
    pub title: Option<String>,
    pub said: Known<SaidOnIt>,
    pub may_be_replaced_by: Vec<MergedOne>,
    pub could_not_be_looked_up: Vec<String>,
    pub over_the_limit_and_not_looked_up: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PullRequests {
    pub issue_is_open: bool,
    pub closed_unmerged: Vec<ClosedUnmerged>,
    pub merged_without_closing_it: Vec<MergedOne>,
    pub titles_left_out: usize,
    pub in_repositories_of_others: usize,
    pub missing: Option<String>,
    #[serde(skip)]
    pub heads: Vec<Head>,
}

fn owner_of(url: &str) -> Option<String> {
    let link: Link = url.parse().ok()?;
    Some(link.owner.to_ascii_lowercase())
}

struct Reading<'a> {
    checkout: &'a Checkout<'a>,
    gh: &'a Gh,
    at: &'a Link,
    viewer: Who,
}

impl Reading<'_> {
    fn is_near(&self, url: &str) -> bool {
        owner_of(url).is_some_and(|owner| owner.eq_ignore_ascii_case(&self.at.owner))
    }

    fn said_on(&self, one: &Raw) -> anyhow::Result<SaidOnIt> {
        let link: Link = one.url.parse().map_err(anyhow::Error::msg)?;
        let said = remarks_of(self.gh, self.checkout.root, &link.issue())?;
        let author = one.author.as_ref().map(Who::from);
        let us: Vec<Who> = author.into_iter().chain([self.viewer.clone()]).collect();
        let discussion = Discussion::of(&said, &us);
        let mut words: Vec<_> = discussion
            .talks
            .iter()
            .filter(|talk| talk.place.thread().is_none())
            .flat_map(|talk| talk.said.iter().copied())
            .filter(|(_, text)| !text.trim().is_empty())
            .collect();
        words.sort_by_key(|(remark, _)| remark.at);
        let closer = one
            .closings
            .one()
            .and_then(|closing| closing.actor.as_ref());
        let closer = closer.map(Who::from);
        let closed_at = one.closed_at.unwrap_or(Timestamp::MAX);
        let (until_closed, since): (Vec<usize>, Vec<usize>) = (0..words.len())
            .filter(|place| {
                let author = words[*place].0.author.as_ref().map(Who::from);
                closer.is_some() && author == closer
            })
            .partition(|place| words[*place].0.at <= closed_at);
        let mut places: Vec<usize> = until_closed
            .last()
            .into_iter()
            .chain(since.first())
            .copied()
            .collect();
        places.sort_by_key(|place| words[*place].0.at.duration_since(closed_at).abs());
        let newest = words.len().checked_sub(1);
        places.extend(newest.filter(|newest| !places.contains(newest)));
        let last_words: Vec<LastWords> = places
            .into_iter()
            .map(|place| words[place])
            .map(|(remark, text)| LastWords {
                by: remark.author.as_ref().map(|author| author.login.clone()),
                at: remark.at,
                url: remark.url.clone(),
                text: text.trim().to_owned(),
            })
            .collect();
        let mut open_remarks = OpenRemark::all(&discussion);
        open_remarks.retain(|open| last_words.iter().all(|words| words.url != open.url));
        Ok(SaidOnIt {
            last_words,
            open_remarks,
            left_out: discussion.left_out,
        })
    }

    fn look_up(&self, at: &IssueRef) -> anyhow::Result<Option<Brief>> {
        let (owner, name) = at.repo.split_once('/').unwrap_or_default();
        let repository = [format!("owner={owner}"), format!("name={name}")];
        let number = format!("number={}", at.number);
        let looked: anyhow::Result<OfRepository<Looked>> = asked_of(
            self.gh,
            self.checkout.root,
            NAMED,
            &["-f", &repository[0], "-f", &repository[1]],
            &["-F", &number],
            &[],
        );
        match looked {
            Ok(looked) => Ok(looked
                .repository
                .issue_or_pull_request
                .and_then(Source::pull_request)),
            Err(error) if format!("{error:#}").contains(NO_SUCH_NUMBER) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn merged_one(&self, brief: &Brief, why: Option<String>) -> Option<MergedOne> {
        Some(MergedOne {
            name: self.at.name_of(brief.number, &brief.url),
            url: brief.url.clone(),
            merged_at: brief.merged_at.filter(|_| brief.state == MERGED)?,
            title: None,
            why_named: why,
        })
    }

    fn closed(&self, one: &NamesIt, all: &[NamesIt], is_read: bool) -> ClosedUnmerged {
        let raw = &one.raw;
        let said = match is_read {
            true => super::known(self.said_on(raw)),
            false => Known::NotRead(format!(
                "only those of the {MOST_LISTED} closed last are read"
            )),
        };
        let mut could_not_be_looked_up = Vec::new();
        let mut over_the_limit_and_not_looked_up = Vec::new();
        let mut looked_up = 0;
        let naming_it: Vec<&Brief> = raw
            .named_by
            .nodes
            .iter()
            .flatten()
            .filter_map(|naming| match &naming.source {
                Some(Source::PullRequest(brief)) => Some(brief),
                _ => None,
            })
            .filter(|brief| self.is_near(&brief.url))
            .collect();
        let mut candidates: Vec<(Brief, &str)> = Vec::new();
        if let Known::Read(said) = &said {
            for at in self.named_in(&said.last_words, raw) {
                let is_it = |url: &str| url.parse::<Link>().is_ok_and(|link| link.issue() == at);
                let known = all
                    .iter()
                    .find(|other| is_it(&other.raw.url))
                    .map(|other| other.raw.brief())
                    .or_else(|| {
                        let brief = naming_it.iter().find(|brief| is_it(&brief.url))?;
                        Some((*brief).clone())
                    });
                if let Some(known) = known {
                    candidates.push((known, NAMED_IN_ITS_LAST_WORDS));
                    continue;
                }
                let name = match at.repo == self.at.repository() {
                    true => format!("#{}", at.number),
                    false => format!("{}#{}", at.repo, at.number),
                };
                if looked_up == MOST_LOOKED_UP {
                    over_the_limit_and_not_looked_up.push(name);
                    continue;
                }
                looked_up += 1;
                match self.look_up(&at) {
                    Ok(found) => {
                        candidates.extend(found.map(|found| (found, NAMED_IN_ITS_LAST_WORDS)));
                    }
                    Err(_) => could_not_be_looked_up.push(name),
                }
            }
        }
        candidates.extend(
            naming_it
                .into_iter()
                .map(|brief| (brief.clone(), "it names the closed one")),
        );
        if one.is_linked {
            candidates.extend(
                all.iter()
                    .filter(|other| other.is_linked)
                    .map(|other| (other.raw.brief(), "it is linked to this issue too")),
            );
        }
        let mut may_be_replaced_by: Vec<MergedOne> = Vec::new();
        for (brief, why) in candidates {
            let known = may_be_replaced_by
                .iter()
                .any(|known| known.url == brief.url);
            if let Some(merged) = self.merged_one(&brief, Some(why.to_owned()))
                && !known
                && merged.url != raw.url
                && merged.merged_at > raw.created_at
            {
                may_be_replaced_by.push(merged);
            }
        }
        ClosedUnmerged {
            name: self.at.name_of(raw.number, &raw.url),
            url: raw.url.clone(),
            closed_at: raw.closed_at,
            only_names_the_issue: !one.is_linked,
            title: None,
            said,
            may_be_replaced_by,
            could_not_be_looked_up,
            over_the_limit_and_not_looked_up,
        }
    }

    fn named_in(&self, words: &[LastWords], raw: &Raw) -> Vec<IssueRef> {
        let Ok(own) = raw.url.parse::<Link>() else {
            return Vec::new();
        };
        let mut named: Vec<IssueRef> = Vec::new();
        for LastWords { text, .. } in words {
            let repo = own.repository();
            let numbers = issues_named_in(text)
                .into_iter()
                .filter(|issue| issue.is_in(&repo))
                .map(|issue| IssueRef {
                    repo: repo.clone(),
                    number: issue.number,
                });
            let links = text
                .split(|c: char| c.is_whitespace() || "()<>[]\"'`,".contains(c))
                .filter_map(|word| word.trim_end_matches(['.', ':', ';', '!']).parse().ok())
                .filter(|link: &Link| self.is_near(&link.url()) && link.host == own.host)
                .map(|link| link.issue());
            for at in numbers.chain(links) {
                if at != own.issue() && at != self.at.issue() && !named.contains(&at) {
                    named.push(at);
                }
            }
        }
        named
    }
}

pub fn read(
    checkout: &Checkout<'_>,
    gh: &Gh,
    at: &Link,
    issue_is_open: bool,
) -> anyhow::Result<PullRequests> {
    let repository = [format!("owner={}", at.owner), format!("name={}", at.name)];
    let repository = ["-f", &repository[0], "-f", &repository[1]];
    let number = format!("number={}", at.number);
    let mut naming: List<Naming<Box<Raw>>> = List::unread();
    let mut linked: List<Raw> = List::unread();
    let mut viewer = None;
    for _ in 0..MOST_PAGES {
        let cursors = [naming.cursor("after")];
        let answer: Answer = asked_of(
            gh,
            checkout.root,
            TRIES,
            &repository,
            &["-F", &number],
            &cursors,
        )?;
        if viewer.is_none() {
            viewer = Some(Who::from(&answer.viewer));
            linked.takes(Some(
                answer.repository.issue.closed_by_pull_requests_references,
            ));
        }
        naming.takes(Some(answer.repository.issue.timeline_items));
        if !naming.is_unfinished() {
            break;
        }
    }
    let viewer = viewer.ok_or_else(|| anyhow::anyhow!("no page was asked for"))?;
    let missing = naming.missing().or_else(|| linked.missing());
    let reading = Reading {
        checkout,
        gh,
        at,
        viewer,
    };
    let mut all: Vec<NamesIt> = Vec::new();
    let named = naming
        .items
        .into_iter()
        .filter_map(|event| event.source?.pull_request())
        .map(|raw| NamesIt {
            raw: *raw,
            is_linked: false,
        });
    let linked = linked.items.into_iter().map(|raw| NamesIt {
        raw,
        is_linked: true,
    });
    for one in linked.chain(named) {
        if !all.iter().any(|known| known.raw.id == one.raw.id) {
            all.push(one);
        }
    }
    let before = all.len();
    all.retain(|one| one.is_linked || reading.is_near(&one.raw.url));
    let in_repositories_of_others = before - all.len();
    all.sort_by_key(|one| std::cmp::Reverse(one.raw.closed_at));
    let tried: Vec<&NamesIt> = all
        .iter()
        .filter(|one| one.raw.state == CLOSED || (one.raw.state == MERGED && !one.is_linked))
        .collect();
    let ids: Vec<&str> = tried.iter().map(|one| one.raw.id.as_str()).collect();
    let trusted = gh.trusted(checkout.root, &ids)?;
    let title = |raw: &Raw| trusted.text(&raw.id).then(|| one_line(&raw.title));
    let titles_left_out = tried
        .iter()
        .filter(|one| !trusted.text(&one.raw.id))
        .count();
    let closed_unmerged = tried
        .iter()
        .filter(|one| one.raw.state == CLOSED)
        .enumerate()
        .map(|(nth, one)| ClosedUnmerged {
            title: title(&one.raw),
            ..reading.closed(one, &all, nth < MOST_LISTED)
        })
        .collect();
    let merged_without_closing_it = tried
        .iter()
        .filter_map(|one| {
            Some(MergedOne {
                title: title(&one.raw),
                ..reading.merged_one(&one.raw.brief(), None)?
            })
        })
        .collect();
    let heads = all
        .iter()
        .map(|NamesIt { raw, .. }| Head {
            name: format!(
                "{} {}",
                raw.state.to_lowercase(),
                at.name_of(raw.number, &raw.url)
            ),
            branch: raw.head_ref_name.clone(),
            commit: raw.head_ref_oid.clone(),
            merged_into: (raw.state == MERGED).then(|| raw.base_ref_name.clone()),
        })
        .collect();
    Ok(PullRequests {
        issue_is_open,
        closed_unmerged,
        merged_without_closing_it,
        titles_left_out,
        in_repositories_of_others,
        missing,
        heads,
    })
}

fn first_of(names: &[String]) -> String {
    let shown = names[..names.len().min(MOST_LISTED)].join(", ");
    match names.len().saturating_sub(MOST_LISTED) {
        0 => shown,
        rest => format!("{shown} and {rest} more"),
    }
}

impl MergedOne {
    fn human(&self) -> String {
        format!("{} {}, merged {}", self.name, self.url, self.merged_at)
    }
}

impl ClosedUnmerged {
    fn human(&self) -> String {
        let mut says = format!("- {} {}", self.name, self.url);
        if let Some(at) = self.closed_at {
            says.push_str(&format!(", closed {at}"));
        }
        if self.only_names_the_issue {
            says.push_str("; it names this issue and is not linked to it");
        }
        match &self.said {
            Known::NotRead(why) => {
                says.push_str(&format!("; last words and remarks: unread ({why})"))
            }
            Known::Read(said) => {
                says.push_str(match said.last_words.is_empty() {
                    true => "; no last words that can be given",
                    false => "; its last words are given below",
                });
                says.push_str(&format!("; {}", remarks_counted(said.open_remarks.len())));
                if said.left_out > 0 {
                    says.push_str(&format!(
                        "; left out, since accounts this factory does not read wrote them: {} × text in an open place",
                        said.left_out
                    ));
                }
            }
        }
        for merged in &self.may_be_replaced_by {
            let why = merged.why_named.as_deref().unwrap_or_default();
            says.push_str(&format!("; may be replaced by {} ({why})", merged.human()));
        }
        if !self.could_not_be_looked_up.is_empty() {
            says.push_str(&format!(
                "; its last words name {}, which could not be read",
                first_of(&self.could_not_be_looked_up)
            ));
        }
        if !self.over_the_limit_and_not_looked_up.is_empty() {
            says.push_str(&format!(
                "; its last words also name {}, which GitHub was not asked about, since at most {MOST_LOOKED_UP} are looked up for each pull request",
                first_of(&self.over_the_limit_and_not_looked_up)
            ));
        }
        says
    }

    fn text(&self) -> Option<Text> {
        let Known::Read(said) = &self.said else {
            return None;
        };
        let words = said.last_words.iter().map(|words| {
            let by = words.by.as_deref().unwrap_or(SOMEONE);
            let lines = words.text.lines().map(|line| format!("\n    {line}"));
            format!(
                "last words by {by}, {} {}{}",
                words.at,
                words.url,
                lines.collect::<String>()
            )
        });
        let open = said
            .open_remarks
            .iter()
            .map(|open| format!("open remark {}\n{}", open.human(), open.text()));
        let all: Vec<String> = words.chain(open).collect();
        (!all.is_empty()).then(|| Text {
            source: format!(
                "the last words and open remarks on closed pull request {}",
                self.name
            ),
            text: all.join("\n"),
            how: format!("; the whole: {}", self.url),
            least: match said.last_words.is_empty() {
                true => LEAST_OF_A_TEXT,
                false => LEAST_OF_LAST_WORDS,
            },
        })
    }
}

impl PullRequests {
    pub fn own_words(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let missing = self.missing.as_ref().map(|missing| format!(" ({missing})"));
        let missing = missing.unwrap_or_default();
        let closed = "Pull requests for it closed without a merge";
        match self.closed_unmerged.is_empty() {
            true => lines.push(format!(
                "{closed}: none among those GitHub lists as naming it{missing}"
            )),
            false => lines.extend(listed(
                &format!("{closed}{missing}"),
                &self.closed_unmerged,
                ClosedUnmerged::human,
            )),
        }
        let merged = "Merged pull requests that name it without closing it";
        let may_be_fixed = match self.issue_is_open {
            true => ": may be fixed already",
            false => "",
        };
        match self.merged_without_closing_it.is_empty() {
            true => lines.push(format!(
                "{merged}: none among those GitHub lists as naming it{missing}"
            )),
            false => lines.extend(listed(
                &format!("{merged}{missing}"),
                &self.merged_without_closing_it,
                |one| format!("- {}{may_be_fixed}", one.human()),
            )),
        }
        if self.titles_left_out > 0 {
            lines.push(format!(
                "Left out here, since accounts this factory does not read wrote it: {} × title of a pull request",
                self.titles_left_out
            ));
        }
        if self.in_repositories_of_others > 0 {
            lines.push(format!(
                "Not listed: {} more in repositories of other owners",
                self.in_repositories_of_others
            ));
        }
        lines
    }

    pub fn titles(&self) -> Vec<(&str, &str)> {
        let closed = self.closed_unmerged.iter().take(MOST_LISTED);
        let merged = self.merged_without_closing_it.iter().take(MOST_LISTED);
        closed
            .map(|one| (&one.name, &one.title))
            .chain(merged.map(|one| (&one.name, &one.title)))
            .filter_map(|(name, title)| Some((name.as_str(), title.as_deref()?)))
            .collect()
    }

    pub fn texts(&self) -> Vec<Text> {
        self.closed_unmerged
            .iter()
            .take(MOST_LISTED)
            .filter_map(ClosedUnmerged::text)
            .collect()
    }
}
