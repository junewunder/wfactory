use std::fmt::{Display, Formatter};

use jiff::{SignedDuration, Timestamp};
use machines::claim_request::{Event, State};
use machines::{Machine, step};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use store::Store;
use strum::Display;
use tracker::Fence;

use crate::claim_part::{shown_login, told_in};
use crate::fence::{
    Author, Closing, Drafts, Looked, Site, age_in_words, gh_answer, held_elsewhere, holds_at,
    newest_claim,
};
use crate::git::Git;
use crate::issues::{GITHUB_KEY_PREFIX, issue_of_key};
use crate::words::BOT_SUFFIX;
use crate::{Error, TakeFailed};

pub const SILENT_FOR: SignedDuration = SignedDuration::from_hours(72);
pub const ANSWER_WITHIN: SignedDuration = SignedDuration::from_hours(24);
const CLOCKS_DIFFER_BY: SignedDuration = SignedDuration::from_hours(24);
const ASKED_BY_WF: &str = "<!-- wf claim: asked ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignKind {
    #[strum(serialize = "the draft was opened")]
    Opened,
    #[strum(serialize = "their factory confirmed the claim")]
    Confirmed,
    #[strum(serialize = "its branch was pushed to")]
    Pushed,
    #[strum(serialize = "they commented on the draft")]
    Commented,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Sign {
    pub kind: SignKind,
    pub at: Timestamp,
}

impl Sign {
    fn said(self, now: Timestamp) -> String {
        format!(
            "{} {} ago ({})",
            self.kind,
            age_in_words(now.duration_since(self.at)),
            to_the_minute(self.at)
        )
    }
}

fn to_the_minute(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AskedHolder {
    pub key: String,
    pub pull_request: u64,
    pub url: String,
    pub holder: Option<String>,
    pub last_sign: Sign,
    pub now_asked: bool,
    pub answered: bool,
    pub can_be_taken_at: Option<Timestamp>,
    pub can_be_taken: bool,
    #[serde(skip)]
    now: Timestamp,
}

impl Display for AskedHolder {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let holder = self.holder.as_deref().unwrap_or("the holder");
        let (key, url) = (short(&self.key), &self.url);
        let Some(at) = self.can_be_taken_at.filter(|_| !self.answered) else {
            return write!(
                f,
                "the request for {key} is over: {}. {holder} keeps the claim in {url}",
                self.last_sign.said(self.now)
            );
        };
        let at = to_the_minute(at);
        if self.can_be_taken {
            write!(
                f,
                "{holder} gave no sign on {url} since they were asked: `take` with {key} takes the issue over now, starting from the commits already pushed. No lane does so by itself"
            )
        } else if self.now_asked {
            write!(
                f,
                "asked {holder} for {key} on {url}. Without a sign from them by {at}, `take` with {key} takes the issue over then"
            )
        } else {
            write!(
                f,
                "{holder} was already asked for {key} on {url} and has until {at}. Without a sign from them, `take` with {key} takes the issue over then"
            )
        }
    }
}

fn short(key: &str) -> &str {
    key.trim_start_matches(GITHUB_KEY_PREFIX)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Viewed {
    url: String,
    state: String,
    is_draft: bool,
    created_at: Timestamp,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    author: Option<Author>,
    #[serde(default)]
    comments: Vec<Said>,
    #[serde(default)]
    reviews: Vec<Said>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Said {
    #[serde(default)]
    author: Option<Author>,
    #[serde(default)]
    body: String,
    #[serde(default, alias = "submittedAt")]
    created_at: Option<Timestamp>,
}

#[derive(Deserialize)]
struct Push {
    timestamp: Timestamp,
}

#[derive(Debug)]
struct Held {
    number: u64,
    url: String,
    holder: Option<String>,
    tip: String,
    last_sign: Sign,
    asked_by_wf: Vec<(String, Option<Timestamp>)>,
}

enum Claimed {
    Held(Held),
    Gone,
    NotToBeAskedFor { why: String },
}

fn same_account(one: &str, other: &str) -> bool {
    let bare = |login: &str| {
        login
            .trim()
            .trim_start_matches("app/")
            .trim_end_matches(BOT_SUFFIX)
            .to_ascii_lowercase()
    };
    bare(one) == bare(other)
}

impl Site<'_> {
    fn claim_in(&self, key: &str, branch: &str, number: u64) -> Result<Claimed, Error> {
        let dir = &self.repo.root;
        let shown = self.gh.run(
            dir,
            &[
                "pr",
                "view",
                &number.to_string(),
                "--json",
                "url,state,isDraft,createdAt,body,author,comments,reviews",
            ],
        )?;
        let viewed: Viewed = serde_json::from_str(&shown).map_err(|error| {
            gh_answer(
                &format!("pr view {number}"),
                &self.gh.answer_in_an_error(&shown),
                error,
            )
        })?;
        if !viewed.state.eq_ignore_ascii_case("OPEN") {
            return Ok(Claimed::Gone);
        }
        if !viewed.is_draft {
            return Ok(Claimed::NotToBeAskedFor {
                why: format!(
                    "{} is ready for review and no longer a draft, so its work is done and waits for a review or a merge",
                    viewed.url
                ),
            });
        }
        let Some(tip) = self.remote_tip_fetched(branch)? else {
            return Ok(Claimed::Gone);
        };
        let Some(claim) = newest_claim(&self.git, dir, key, &tip)? else {
            return Ok(Claimed::NotToBeAskedFor {
                why: format!(
                    "{} holds no claim that wf wrote, so nothing confirms it by itself: ask its author",
                    viewed.url
                ),
            });
        };
        let told = told_in(viewed.body.as_deref().unwrap_or_default()).unwrap_or_default();
        let holder = told
            .login
            .or_else(|| shown_login(&viewed.author.as_ref()?.login));
        let mut signs = vec![(SignKind::Opened, viewed.created_at)];
        signs.extend(told.confirmed.map(|at| (SignKind::Confirmed, at)));
        signs.push((SignKind::Pushed, claim.at));
        signs.push((SignKind::Pushed, self.committed_at(&tip)?));
        signs.extend(self.last_push_to(branch)?.map(|at| (SignKind::Pushed, at)));
        let mut asked_by_wf = Vec::new();
        for said in viewed.comments.into_iter().chain(viewed.reviews) {
            if said.body.starts_with(ASKED_BY_WF) {
                asked_by_wf.push((said.body, said.created_at));
                continue;
            }
            let by_the_holder = match (&holder, &said.author) {
                (Some(holder), Some(author)) => same_account(holder, &author.login),
                (None, _) => true,
                (Some(_), None) => false,
            };
            if by_the_holder {
                signs.extend(said.created_at.map(|at| (SignKind::Commented, at)));
            }
        }
        let latest_believed = self
            .now
            .saturating_add(CLOCKS_DIFFER_BY)
            .unwrap_or(self.now);
        let last_sign = signs
            .into_iter()
            .filter(|(_, at)| *at <= latest_believed)
            .max_by_key(|(_, at)| *at)
            .map_or(
                Sign {
                    kind: SignKind::Opened,
                    at: self.now,
                },
                |(kind, at)| Sign { kind, at },
            );
        Ok(Claimed::Held(Held {
            number,
            url: viewed.url,
            holder,
            tip,
            last_sign,
            asked_by_wf,
        }))
    }

    fn committed_at(&self, tip: &str) -> Result<Timestamp, Error> {
        let shown = self
            .git
            .run(&self.repo.root, &["log", "-1", "--format=%ct", tip])?;
        Ok(shown
            .trim()
            .parse()
            .ok()
            .and_then(|seconds| Timestamp::from_second(seconds).ok())
            .unwrap_or(Timestamp::UNIX_EPOCH))
    }

    fn last_push_to(&self, branch: &str) -> Result<Option<Timestamp>, Error> {
        let path = format!("repos/{{owner}}/{{repo}}/activity?ref=refs/heads/{branch}&per_page=1");
        let shown = self.gh.run(&self.repo.root, &["api", &path])?;
        let pushes: Vec<Push> = serde_json::from_str(&shown)
            .map_err(|error| gh_answer(&format!("api {path}"), &shown, error))?;
        Ok(pushes.into_iter().map(|push| push.timestamp).max())
    }
}

#[derive(Debug)]
struct Request {
    id: i64,
    pull_request: u64,
    tip: String,
    last_sign_at: Timestamp,
    token: String,
    state: State,
    asked_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    ShowedLife(Sign),
    WaitsUntil(Timestamp),
    MayBeTaken { since: Timestamp },
}

impl Request {
    fn under(store: &Store, key: &str) -> Result<Option<Request>, Error> {
        let row = store
            .sql()?
            .query_row(
                "SELECT id, pull_request, tip, last_sign_at, token, state, asked_at
                 FROM claim_request WHERE key = ?1 AND ended_at IS NULL",
                [key],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<i64>>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, pull_request, tip, last_sign_at, token, state, asked_at)) = row else {
            return Ok(None);
        };
        let unread = |what: String| Error::HolderNotAsked {
            why: format!("the state holds a request for {key} that wf cannot read: {what}"),
        };
        let time = |at: i64| {
            Timestamp::from_millisecond(at).map_err(|error| unread(format!("{at}: {error}")))
        };
        Ok(Some(Request {
            id,
            pull_request: u64::try_from(pull_request)
                .map_err(|error| unread(format!("{pull_request}: {error}")))?,
            tip,
            last_sign_at: time(last_sign_at)?,
            token,
            state: state.parse().map_err(|_| unread(state.clone()))?,
            asked_at: asked_at.map(time).transpose()?,
        }))
    }

    fn begun(store: &Store, key: &str, held: &Held, now: Timestamp) -> Result<Request, Error> {
        let pull_request = i64::try_from(held.number).map_err(|error| Error::HolderNotAsked {
            why: format!("pull request {}: {error}", held.number),
        })?;
        let token = uuid::Uuid::now_v7().simple().to_string();
        let conn = store.sql()?;
        conn.execute(
            "INSERT INTO claim_request (key, pull_request, holder, tip, last_sign_at, token, state, began_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                key,
                pull_request,
                held.holder,
                held.tip,
                held.last_sign.at.as_millisecond(),
                token,
                State::INITIAL.to_string(),
                now.as_millisecond()
            ],
        )?;
        let id = conn.last_insert_rowid();
        tracing::info!(name: "claim_request.began", machine = State::NAME, id, key, number = held.number, holder = held.holder, tip = held.tip, last_sign = %held.last_sign.at, "claim_request.began");
        Ok(Request {
            id,
            pull_request: held.number,
            tip: held.tip.clone(),
            last_sign_at: held.last_sign.at,
            token,
            state: State::INITIAL,
            asked_at: None,
        })
    }

    fn moved(&mut self, store: &Store, event: Event, at: Timestamp) -> Result<(), Error> {
        let from = self.state;
        let to = step(from, event).map_err(store::Error::from)?;
        if to == State::Asked {
            self.asked_at = Some(at);
        }
        let changed = store.sql()?.execute(
            "UPDATE claim_request SET state = ?2, asked_at = ?3, ended_at = ?4 WHERE id = ?1 AND state = ?5",
            params![
                self.id,
                to.to_string(),
                self.asked_at.map(Timestamp::as_millisecond),
                to.is_final().then(|| at.as_millisecond()),
                from.to_string()
            ],
        )?;
        self.state = to;
        if changed > 0 {
            tracing::info!(name: "claim_request.moved", machine = State::NAME, id = self.id, number = self.pull_request, from = %from, event = %event, to = %to, "claim_request.moved");
        }
        Ok(())
    }

    fn judged(&self, held: &Held, now: Timestamp) -> Verdict {
        if held.last_sign.at.as_millisecond() > self.last_sign_at.as_millisecond() {
            return Verdict::ShowedLife(held.last_sign);
        }
        if held.tip != self.tip {
            return Verdict::ShowedLife(Sign {
                kind: SignKind::Pushed,
                at: held.last_sign.at,
            });
        }
        let since = self.asked_at.unwrap_or(now);
        let until = since.saturating_add(ANSWER_WITHIN).unwrap_or(now);
        if self.state == State::Asked && until <= now {
            Verdict::MayBeTaken { since }
        } else {
            Verdict::WaitsUntil(until)
        }
    }
}

fn comment(token: &str, key: &str, held: &Held, until: Timestamp) -> String {
    let holder = held
        .holder
        .as_ref()
        .map_or_else(String::new, |login| format!("@{login}, "));
    format!(
        "{ASKED_BY_WF}{token} -->\n{holder}this draft holds {}, and there has been no sign from you or your factory since {}. Do you still work on it? A comment here, a push to the branch or your factory running again keeps the claim. Without any of these by {}, somebody else may take the issue over, starting from the commits already pushed.",
        short(key),
        to_the_minute(held.last_sign.at),
        to_the_minute(until)
    )
}

pub fn ask_holder(
    store: &Store,
    drafts: &Drafts,
    key: &str,
    now: Timestamp,
) -> Result<AskedHolder, Error> {
    let refused = |why: String| Error::HolderNotAsked { why };
    let at = issue_of_key(key).ok_or_else(|| {
        refused(format!(
            "{key} is no GitHub issue, and only a claim on one is held by a draft"
        ))
    })?;
    let _lock = crate::work::hold(
        store.state_dir(),
        "claim-requests",
        &tracker::branch_from_key(key).replace('/', "-"),
    )?;
    let gh = drafts.gh.impatient();
    let site = Site {
        git: Git::limited_to(drafts.git_limit),
        gh: &gh,
        repo: &drafts.repo,
        now,
    };
    let _span = tracing::info_span!("ask_holder", key).entered();
    let existing = crate::unit_with_key(store, key)?;
    let branch = match existing {
        Some(unit) => crate::unit_branch(store, unit)?,
        None => tracker::branch_from_key(key),
    };
    let mut request = Request::under(store, key)?;
    let looked = site.look(&at.repo, at.number)?;
    let closing = the_draft_on(&looked, &branch);
    let claimed = match closing {
        Some(closing) => site.claim_in(key, &branch, closing.number)?,
        None => Claimed::Gone,
    };
    if let Some(open) = &mut request
        && (matches!(claimed, Claimed::Gone)
            || closing.is_some_and(|closing| closing.number != open.pull_request))
    {
        open.moved(store, Event::DraftGone, now)?;
        request = None;
    }
    if looked.closed {
        return Err(refused(format!(
            "{} is closed, so there is nothing to ask for",
            short(key)
        )));
    }
    if let Some(other) = looked
        .closing
        .iter()
        .find(|closing| !closing.is_from(&branch))
    {
        return Err(refused(format!(
            "{}. Only the holder of a draft that wf opened from {branch} can be asked",
            held_elsewhere(short(key), other, now)
        )));
    }
    let held = match claimed {
        Claimed::Held(held) => held,
        Claimed::Gone => {
            return Err(refused(format!(
                "no open draft holds {}: take it as any other issue",
                short(key)
            )));
        }
        Claimed::NotToBeAskedFor { why } => {
            if let Some(open) = &mut request {
                open.moved(store, Event::HolderShowedLife, now)?;
            }
            return Err(refused(why));
        }
    };
    if let Some(unit) = existing
        && let Some(fence) = tracker::fence_of(store.sql()?, unit)?
        && holds_at(&site.git, &drafts.repo.root, key, &fence.claim, &held.tip)?
    {
        return Err(refused(format!(
            "unit {unit} of this factory holds {} itself",
            short(key)
        )));
    }
    let answer = |verdict: Verdict, now_asked: bool, held: &Held| AskedHolder {
        key: key.to_owned(),
        pull_request: held.number,
        url: held.url.clone(),
        holder: held.holder.clone(),
        last_sign: match verdict {
            Verdict::ShowedLife(sign) => sign,
            Verdict::WaitsUntil(_) | Verdict::MayBeTaken { .. } => held.last_sign,
        },
        now_asked,
        answered: matches!(verdict, Verdict::ShowedLife(_)),
        can_be_taken_at: match verdict {
            Verdict::ShowedLife(_) => None,
            Verdict::WaitsUntil(until) => Some(until),
            Verdict::MayBeTaken { since } => since.saturating_add(ANSWER_WITHIN).ok(),
        },
        can_be_taken: matches!(verdict, Verdict::MayBeTaken { .. }),
        now,
    };
    let mut request = match request {
        Some(mut open) => {
            let verdict = open.judged(&held, now);
            if matches!(verdict, Verdict::ShowedLife(_)) {
                open.moved(store, Event::HolderShowedLife, now)?;
                return Ok(answer(verdict, false, &held));
            }
            if open.state == State::Asked {
                return Ok(answer(verdict, false, &held));
            }
            open
        }
        None => {
            let from = held
                .last_sign
                .at
                .saturating_add(SILENT_FOR)
                .unwrap_or(held.last_sign.at);
            if now < from {
                return Err(refused(format!(
                    "{} is not silent: {} holds it in {}, and {}. They can be asked once nothing has come from them for {}, from {}",
                    short(key),
                    held.holder.as_deref().unwrap_or("someone"),
                    held.url,
                    held.last_sign.said(now),
                    age_in_words(SILENT_FOR),
                    to_the_minute(from)
                )));
            }
            Request::begun(store, key, &held, now)?
        }
    };
    let posted = held
        .asked_by_wf
        .iter()
        .find(|(body, _)| body.contains(&request.token));
    let asked_at = match posted {
        Some((_, at)) => at.unwrap_or(now).min(now),
        None => {
            let until = now.saturating_add(ANSWER_WITHIN).unwrap_or(now);
            let body = comment(&request.token, key, &held, until);
            let number = held.number.to_string();
            gh.run(
                &drafts.repo.root,
                &["pr", "comment", &number, "--body", &body],
            )?;
            now
        }
    };
    request.moved(store, Event::Commented, asked_at)?;
    Ok(answer(request.judged(&held, now), true, &held))
}

fn the_draft_on<'l>(looked: &'l Looked, branch: &str) -> Option<&'l Closing> {
    looked
        .closing
        .iter()
        .find(|closing| closing.is_from(branch))
}

fn not_to_be_taken(
    store: &Store,
    site: &Site<'_>,
    key: &str,
    request: &mut Request,
    claimed: &Claimed,
) -> Result<Option<String>, Error> {
    let held = match claimed {
        Claimed::Held(held) => held,
        Claimed::Gone => {
            request.moved(store, Event::DraftGone, site.now)?;
            return Ok(Some(format!(
                "the draft that held {} went away meanwhile: take the issue again",
                short(key)
            )));
        }
        Claimed::NotToBeAskedFor { why } => {
            request.moved(store, Event::HolderShowedLife, site.now)?;
            return Ok(Some(format!("{} is not taken over: {why}", short(key))));
        }
    };
    let holder = held.holder.as_deref().unwrap_or("its holder");
    Ok(match request.judged(held, site.now) {
        Verdict::MayBeTaken { .. } => None,
        Verdict::ShowedLife(sign) => {
            request.moved(store, Event::HolderShowedLife, site.now)?;
            Some(format!(
                "{} stays with {holder}: since they were asked for it, {}. The request is over, and {} is still theirs",
                short(key),
                sign.kind,
                held.url
            ))
        }
        Verdict::WaitsUntil(_) if request.state == State::Asking => Some(format!(
            "the request to {holder} for {} was not posted yet: run `tracker ask-holder {}` again",
            short(key),
            short(key)
        )),
        Verdict::WaitsUntil(until) => Some(format!(
            "{holder} was asked for {} on {} and has until {} to answer: take it then",
            short(key),
            held.url,
            to_the_minute(until)
        )),
    })
}

pub(crate) fn to_take_over(
    store: &Store,
    site: &Site<'_>,
    key: &str,
    branch: &str,
    ours: Option<&Fence>,
    looked: &Looked,
) -> Result<Option<String>, TakeFailed> {
    let Some(mut request) = Request::under(store, key)? else {
        return Ok(None);
    };
    let Some(closing) =
        the_draft_on(looked, branch).filter(|closing| closing.number == request.pull_request)
    else {
        request.moved(store, Event::DraftGone, site.now)?;
        return Ok(None);
    };
    let claimed = site.claim_in(key, branch, closing.number)?;
    if let (Some(ours), Claimed::Held(held)) = (ours, &claimed)
        && holds_at(&site.git, &site.repo.root, key, &ours.claim, &held.tip)?
    {
        return Ok(None);
    }
    if let Some(why) = not_to_be_taken(store, site, key, &mut request, &claimed)? {
        return Err(why.into());
    }
    Ok(match claimed {
        Claimed::Held(held) => Some(held.tip),
        Claimed::Gone | Claimed::NotToBeAskedFor { .. } => None,
    })
}

pub(crate) fn keeps_from_taking_over(
    store: &Store,
    site: &Site<'_>,
    key: &str,
    fence: &Fence,
    looked: &Looked,
) -> Result<Option<String>, Error> {
    let Some(mut request) = Request::under(store, key)? else {
        return Ok(None);
    };
    let Some(closing) = the_draft_on(looked, &fence.branch)
        .filter(|closing| closing.number == request.pull_request)
    else {
        request.moved(store, Event::DraftGone, site.now)?;
        return Ok(None);
    };
    let claimed = site.claim_in(key, &fence.branch, closing.number)?;
    if let Claimed::Held(held) = &claimed
        && holds_at(&site.git, &site.repo.root, key, &fence.claim, &held.tip)?
    {
        return Ok(None);
    }
    not_to_be_taken(store, site, key, &mut request, &claimed)
}

pub(crate) fn took_over(
    store: &Store,
    key: &str,
    number: u64,
    now: Timestamp,
) -> Result<bool, Error> {
    let Some(mut request) =
        Request::under(store, key)?.filter(|request| request.pull_request == number)
    else {
        return Ok(false);
    };
    request.moved(store, Event::TookOver, now)?;
    Ok(true)
}
