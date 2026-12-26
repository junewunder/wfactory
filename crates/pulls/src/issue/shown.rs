use issue_reading::voice::Voice;
use issue_reading::{LinkedIssue, LinkedIssues, Part, Reason, Said, Seen};
use serde::Serialize;
use wf::{ANSWER_LIMIT_BYTES, Timestamp, ToolAnswer, Trusted};

use crate::issue::link::Link;
use crate::issue::tried::{LEAST_OF_A_TEXT, Text, Tries};
use crate::issue::{InHands, LinkedPullRequest};
use crate::rules::Known;
use crate::text::one_line;

const MOST_LISTED: usize = 12;
const ROOM_FOR_A_FRAME: usize = 320;
const ROOM_FOR_ITS_OWN_WORDS: usize = 1024;
const KEPT_FOR_COMMENTS: usize = 6 * 1024;
const MOST_OF_THE_PARENT: usize = 4 * 1024;
const LEAST_FOR_THE_PARENT: usize = 4 * ROOM_FOR_A_FRAME + 1;
const MOST_OF_THE_TRIES: usize = 8 * 1024;
const ESCAPED: usize = 10;
const OPEN: &str = "open";
const TITLES_AND_LABELS: &str =
    "the titles and labels, one to a line, each after the number it belongs to";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Linked {
    pub name: String,
    pub state: String,
    pub title: Option<String>,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Links {
    pub listed: Vec<Linked>,
    pub missing: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Words {
    pub source: String,
    pub text: String,
    pub left_out_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Comments {
    pub asked_before: Option<usize>,
    pub in_all: usize,
    pub shown: Vec<Words>,
    pub older_left_out: usize,
    pub read_older_with_before: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WordsLeftOut {
    pub title_body_and_labels: bool,
    pub titles_of_linked: usize,
    pub comments: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IssueShown {
    pub number: u64,
    pub url: String,
    pub state: String,
    pub title: Option<String>,
    pub labels: Vec<String>,
    pub assigned: Known<Vec<String>>,
    pub parent: Known<Option<Linked>>,
    pub blocked_by: Known<Links>,
    pub blocking: Known<Links>,
    pub sub_issues: Known<Links>,
    pub pull_requests: Known<Links>,
    pub why_the_parents_text_is_missing: Option<String>,
    pub body: Option<Words>,
    pub parents_text: Option<Words>,
    pub earlier_tries: Option<Tries>,
    pub texts_of_earlier_tries: Vec<Words>,
    pub comments: Comments,
    pub left_out: WordsLeftOut,
}

impl Linked {
    fn is_open(&self) -> bool {
        self.state.starts_with(OPEN)
    }

    fn human(&self) -> String {
        format!("{} {} {}", self.state, self.name, self.url)
    }
}

impl Links {
    fn shown(&self) -> &[Linked] {
        &self.listed[..self.listed.len().min(MOST_LISTED)]
    }

    fn open(&self) -> Vec<&str> {
        let open = self.listed.iter().filter(|linked| linked.is_open());
        open.map(|linked| linked.name.as_str()).collect()
    }

    fn human(&self, what: &str) -> String {
        let missing = self.missing.as_ref().map(|missing| format!(" ({missing})"));
        let missing = missing.unwrap_or_default();
        if self.listed.is_empty() {
            return match missing.is_empty() {
                true => format!("{what}: none"),
                false => format!("{what}: unread{missing}"),
            };
        }
        let mut lines = vec![format!("{what}{missing}:")];
        lines.extend(
            self.shown()
                .iter()
                .map(|linked| format!("- {}", linked.human())),
        );
        let rest = self.listed.get(MOST_LISTED..).unwrap_or_default();
        if !rest.is_empty() {
            let open = rest.iter().filter(|linked| linked.is_open()).count();
            lines.push(format!("- and {} more, {open} of them open", rest.len()));
        }
        lines.join("\n")
    }
}

fn human<T>(known: &Known<T>, what: &str, read: impl FnOnce(&T) -> String) -> String {
    match known {
        Known::Read(value) => read(value),
        Known::NotRead(why) => format!("{what}: unread ({why})"),
    }
}

fn joined(names: &[&str]) -> String {
    match names.get(MOST_LISTED..) {
        Some(rest) if !rest.is_empty() => {
            format!(
                "{} and {} more",
                names[..MOST_LISTED].join(", "),
                rest.len()
            )
        }
        _ => names.join(", "),
    }
}

impl IssueShown {
    fn next_step(&self) -> String {
        if !self.state.starts_with(OPEN) {
            return format!("it is {}", self.state);
        }
        let mut says = Vec::new();
        let mut unknown = Vec::new();
        match &self.blocked_by {
            Known::Read(links) => {
                let open = links.open();
                if !open.is_empty() {
                    says.push(format!("blocked by open {}", joined(&open)));
                } else if links.missing.is_some() {
                    unknown.push("whether it is blocked");
                }
            }
            Known::NotRead(_) => unknown.push("whether it is blocked"),
        }
        let mut hands_unread = false;
        match &self.assigned {
            Known::Read(names) if names.is_empty() => {}
            Known::Read(names) => {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                says.push(format!("assigned to {}", joined(&names)));
            }
            Known::NotRead(_) => hands_unread = true,
        }
        match &self.pull_requests {
            Known::Read(links) => {
                let open = links.open();
                if !open.is_empty() {
                    says.push(format!("in work in open pull request {}", joined(&open)));
                }
                hands_unread |= links.missing.is_some();
            }
            Known::NotRead(_) => hands_unread = true,
        }
        if hands_unread {
            unknown.push("whether someone else has it");
        }
        if says.is_empty() && unknown.is_empty() {
            return String::from("open, with no open blocker and in nobody's hands");
        }
        if says.is_empty() {
            says.push(String::from(OPEN));
        }
        if !unknown.is_empty() {
            says.push(format!("not known: {}", unknown.join(" and ")));
        }
        says.join("; ")
    }

    fn own_words(&self) -> String {
        let mut lines = vec![format!(
            "Issue #{}: {}. {}",
            self.number,
            self.next_step(),
            self.url
        )];
        if !self.labels.is_empty() {
            lines.push(format!(
                "Labels: {} in all, {} given below",
                self.labels.len(),
                self.shown_labels().len()
            ));
        }
        lines.push(human(&self.assigned, "Assigned", |names| {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            match names.is_empty() {
                true => String::from("Assigned: nobody"),
                false => format!("Assigned: {}", joined(&names)),
            }
        }));
        lines.push(human(&self.parent, "Parent", |parent| match parent {
            Some(parent) => format!("Parent: {}", parent.human()),
            None => String::from("Parent: none"),
        }));
        if let Some(why) = &self.why_the_parents_text_is_missing {
            lines.push(format!("Text of the parent: unread ({why})"));
        }
        for (what, links) in [
            ("Blocked by", &self.blocked_by),
            ("Pull requests linked", &self.pull_requests),
            ("Sub-issues", &self.sub_issues),
            ("Blocks", &self.blocking),
        ] {
            lines.push(human(links, what, |links| links.human(what)));
        }
        if self.body.is_none() && !self.left_out.title_body_and_labels {
            lines.push(match self.comments.asked_before {
                None => String::from("Body: empty"),
                Some(_) => String::from("Body: not given again beside older comments"),
            });
        }
        lines.extend(self.earlier_tries.iter().flat_map(Tries::own_words));
        lines.push(self.comments.human(&self.url));
        lines.extend(self.left_out.human());
        lines.join("\n")
    }

    fn shown_labels(&self) -> &[String] {
        &self.labels[..self.labels.len().min(MOST_LISTED)]
    }

    fn titles_and_labels(&self) -> Option<Words> {
        let its_name = format!("#{}", self.number);
        let mut titles: Vec<(&str, &str)> = Vec::new();
        titles.extend(self.title.as_deref().map(|title| (&*its_name, title)));
        let parent = match &self.parent {
            Known::Read(parent) => parent.as_slice(),
            Known::NotRead(_) => &[],
        };
        let lists = [
            &self.blocked_by,
            &self.pull_requests,
            &self.sub_issues,
            &self.blocking,
        ];
        let listed = lists.into_iter().flat_map(|links| match links {
            Known::Read(links) => links.shown(),
            Known::NotRead(_) => &[],
        });
        for linked in parent.iter().chain(listed) {
            if let Some(title) = &linked.title
                && !titles.iter().any(|(name, _)| *name == linked.name)
            {
                titles.push((&linked.name, title));
            }
        }
        for (name, title) in self.earlier_tries.iter().flat_map(Tries::titles) {
            if !titles.iter().any(|(given, _)| *given == name) {
                titles.push((name, title));
            }
        }
        let labels = self.shown_labels().iter();
        let lines: Vec<String> = titles
            .iter()
            .map(|(name, title)| format!("title of {name}: {title}"))
            .chain(labels.map(|label| format!("label of {its_name}: {label}")))
            .collect();
        (!lines.is_empty()).then(|| Words {
            source: String::from(TITLES_AND_LABELS),
            text: lines.join("\n"),
            left_out_bytes: 0,
        })
    }

    pub fn answer(&self) -> ToolAnswer {
        let titles_and_labels = self.titles_and_labels();
        let texts = titles_and_labels
            .iter()
            .chain(&self.body)
            .chain(&self.parents_text)
            .chain(&self.texts_of_earlier_tries)
            .chain(&self.comments.shown);
        texts.fold(ToolAnswer::from(self.own_words()), |answer, words| {
            answer.outside(&words.source, &words.text)
        })
    }
}

impl Comments {
    fn human(&self, url: &str) -> String {
        let mut says = format!(
            "Comments: {} in all, {} given below",
            self.in_all,
            self.shown.len()
        );
        if let Some(before) = self.read_older_with_before {
            says.push_str(&format!(
                ". {} older left out for lack of room: read them with the verb issue, issue {url} and before {before} (`{} issue {url} --before {before}`)",
                self.older_left_out,
                crate::NAME
            ));
        }
        says
    }
}

impl WordsLeftOut {
    fn human(&self) -> Option<String> {
        let counted = [
            (
                self.titles_of_linked,
                "title of a linked issue or pull request",
            ),
            (self.comments, "comment"),
        ];
        let mut left_out: Vec<String> = Vec::new();
        if self.title_body_and_labels {
            left_out.push(String::from("the issue's title, body and labels"));
        }
        left_out.extend(
            counted
                .into_iter()
                .filter(|(count, _)| *count > 0)
                .map(|(count, what)| format!("{count} × {what}")),
        );
        (!left_out.is_empty()).then(|| {
            format!(
                "Left out, since accounts this factory does not read wrote it: {}",
                left_out.join(", ")
            )
        })
    }
}

fn who(voice: Option<Voice>) -> &'static str {
    match voice {
        Some(Voice::Owner) => "the owner",
        Some(Voice::Factory) => "the factory",
        Some(Voice::SomeoneElse) => "someone else",
        None => "an unknown voice",
    }
}

fn takes(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '\n' | '\t' => 1,
            c if c.is_control() => ESCAPED,
            c => c.len_utf8(),
        })
        .sum()
}

fn beginning(text: &str, room: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find(|(_, c)| {
        used += takes(c.encode_utf8(&mut [0; 4]));
        used > room
    });
    match end {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

struct Room(usize);

impl Room {
    fn has(&self, source: &str, text: &str) -> bool {
        ROOM_FOR_A_FRAME + source.len() + takes(text) <= self.0
    }

    fn take(&mut self, source: String, text: &str, most: usize, how: &str) -> Words {
        let mut words = if ROOM_FOR_A_FRAME + source.len() + takes(text) <= most {
            Words {
                source,
                text: text.to_owned(),
                left_out_bytes: 0,
            }
        } else {
            let around = 2 * ROOM_FOR_A_FRAME + source.len() + how.len();
            let kept = beginning(text, most.saturating_sub(around).max(LEAST_OF_A_TEXT));
            let left_out_bytes = text.len() - kept.len();
            Words {
                source: format!("{source}, cut: its last {left_out_bytes} bytes are left out{how}"),
                text: kept.to_owned(),
                left_out_bytes,
            }
        };
        words.text = words.text.trim_end().to_owned();
        self.uses(&words);
        words
    }

    fn uses(&mut self, words: &Words) {
        self.0 = self
            .0
            .saturating_sub(ROOM_FOR_A_FRAME + words.source.len() + takes(&words.text));
    }
}

fn share_of_each(texts: &[Text], room: usize) -> Vec<usize> {
    let needs: Vec<(usize, usize)> = texts
        .iter()
        .map(|text| {
            let whole = ROOM_FOR_A_FRAME + text.source.len() + takes(&text.text);
            let cut = 2 * ROOM_FOR_A_FRAME + text.source.len() + text.how.len() + text.least;
            (cut.min(whole), whole)
        })
        .collect();
    let shares = |level: usize| {
        needs
            .iter()
            .map(move |(least, whole)| level.clamp(*least, *whole))
    };
    let mut low = 0;
    let mut high = needs.iter().map(|(_, whole)| *whole).max().unwrap_or(0);
    while low < high {
        let level = (low + high).div_ceil(2);
        match shares(level).sum::<usize>() <= room {
            true => low = level,
            false => high = level - 1,
        }
    }
    shares(low).collect()
}

fn unix_lines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

struct Linking<'a> {
    at: &'a Link,
    titles_left_out: usize,
}

impl Linking<'_> {
    fn title(&mut self, title: &str, is_read: bool) -> Option<String> {
        self.titles_left_out += usize::from(!is_read);
        is_read.then(|| one_line(title))
    }

    fn issue(&mut self, issue: LinkedIssue, trusted: &Trusted) -> Linked {
        Linked {
            name: self.at.name_of(issue.number, &issue.url),
            state: issue.state.to_lowercase(),
            title: self.title(&issue.title, trusted.text(&issue.id)),
            url: issue.url,
        }
    }

    fn issues(&mut self, list: Part<LinkedIssues>, trusted: &Trusted) -> Known<Links> {
        match list {
            Part::Unread(why) => Known::NotRead(one_line(&why)),
            Part::Read(list) => {
                let missing = list
                    .cut()
                    .map(|(listed, total)| format!("only {listed} of {total} were read"));
                let nodes = list.nodes.into_iter();
                Known::Read(links(
                    nodes.map(|issue| self.issue(issue, trusted)).collect(),
                    missing,
                ))
            }
        }
    }

    fn pull_request(&mut self, linked: LinkedPullRequest, trusted: &Trusted) -> Linked {
        let state = linked.state.to_lowercase();
        Linked {
            name: self.at.name_of(linked.number, &linked.url),
            state: match linked.is_draft && state == OPEN {
                true => format!("{state} draft"),
                false => state,
            },
            title: self.title(&linked.title, trusted.text(&linked.id)),
            url: linked.url,
        }
    }
}

fn links(mut listed: Vec<Linked>, missing: Option<String>) -> Links {
    listed.sort_by_key(|linked| !linked.is_open());
    Links { listed, missing }
}

fn not_given() -> String {
    String::from("GitHub did not give it")
}

fn source_of_comment(n: usize, in_all: usize, said: &Said) -> String {
    let comment = &said.comment;
    let author = comment.author.as_deref().unwrap_or("a deleted account");
    let at = comment.created_at.as_ref().map(Timestamp::to_string);
    let edited = match comment.edited {
        Some(true) => ", edited since",
        _ => "",
    };
    format!(
        "comment {n} of {in_all}, by {author} ({}), {}{edited}, {}",
        who(comment.voice),
        at.unwrap_or_default(),
        comment.url
    )
}

fn api_of_comment(at: &Link, url: &str) -> String {
    let id = url.rsplit_once("issuecomment-").map(|(_, id)| id);
    format!(
        "repos/{}/issues/comments/{}",
        at.repository(),
        id.unwrap_or("ID")
    )
}

fn read_whole(api: &str) -> String {
    format!("; the whole text: gh api {api} --jq .body")
}

fn api_of_issue(at: &Link) -> String {
    format!("repos/{}/issues/{}", at.repository(), at.number)
}

impl IssueShown {
    pub(super) fn of(
        at: Link,
        seen: Seen,
        hands: InHands,
        trusted_pull_requests: &Trusted,
        before: Option<usize>,
        earlier_tries: Option<Tries>,
    ) -> IssueShown {
        let Seen {
            answer,
            reason,
            trusted,
            body_voice,
        } = seen;
        let mut linking = Linking {
            at: &at,
            titles_left_out: 0,
        };
        let parent = match answer.parent {
            Part::Read(parent) => Known::Read(parent.map(|parent| linking.issue(parent, &trusted))),
            Part::Unread(why) => Known::NotRead(one_line(&why)),
        };
        let blocked_by = linking.issues(answer.blocked_by, &trusted);
        let blocking = linking.issues(answer.blocking, &trusted);
        let sub_issues = linking.issues(answer.sub_issues, &trusted);
        let pull_requests = match hands.pull_requests {
            None => Known::NotRead(not_given()),
            Some(list) => {
                let missing = list.missing();
                let items = list.items.into_iter();
                Known::Read(links(
                    items
                        .map(|linked| linking.pull_request(linked, trusted_pull_requests))
                        .collect(),
                    missing,
                ))
            }
        };
        let assigned = match hands.assigned {
            None => Known::NotRead(not_given()),
            Some(list) => match list.missing() {
                Some(missing) => Known::NotRead(missing),
                None => Known::Read(list.items.into_iter().map(|who| who.login).collect()),
            },
        };
        let titles_of_linked = linking.titles_left_out;
        let is_read = body_voice.is_some();
        let in_all = answer.comments.len();
        let heard: Vec<(usize, &Said)> = answer
            .comments
            .iter()
            .enumerate()
            .map(|(at, said)| (at + 1, said))
            .filter(|(_, said)| trusted.comment(&said.id))
            .collect();
        let comments_left_out = in_all - heard.len();
        let older: Vec<(usize, &Said)> = heard
            .into_iter()
            .filter(|(n, _)| before.is_none_or(|before| *n < before))
            .collect();
        let (parents_words, why_the_parents_text_is_missing) = match reason {
            Some(Reason::ParentIssue { body, url, .. }) => (Some((body, url)), None),
            Some(Reason::ParentUnread { why }) => (None, Some(one_line(&why))),
            None => (None, None),
        };
        let mut shown = IssueShown {
            number: at.number,
            url: answer.url,
            state: answer.state.to_lowercase(),
            title: is_read.then(|| one_line(&answer.title)),
            labels: match is_read {
                true => answer.labels.iter().map(|label| one_line(label)).collect(),
                false => Vec::new(),
            },
            assigned,
            parent,
            blocked_by,
            blocking,
            sub_issues,
            pull_requests,
            why_the_parents_text_is_missing,
            body: None,
            parents_text: None,
            earlier_tries,
            texts_of_earlier_tries: Vec::new(),
            comments: Comments {
                asked_before: before,
                in_all,
                shown: Vec::new(),
                older_left_out: 0,
                read_older_with_before: None,
            },
            left_out: WordsLeftOut {
                title_body_and_labels: !is_read,
                titles_of_linked,
                comments: comments_left_out,
            },
        };
        let own = shown.own_words().len() + ROOM_FOR_ITS_OWN_WORDS;
        let mut room = Room(ANSWER_LIMIT_BYTES.saturating_sub(own));
        if let Some(words) = shown.titles_and_labels() {
            room.uses(&words);
        }
        if before.is_none() {
            let for_comments = match older.is_empty() {
                true => 0,
                false => KEPT_FOR_COMMENTS,
            };
            let framed = |text: &str| 2 * ROOM_FOR_A_FRAME + takes(text);
            let of_comments = older.iter().map(|(_, said)| framed(&said.comment.body));
            let of_the_parent = parents_words.as_ref().map_or(0, |(body, _)| {
                framed(body).clamp(LEAST_FOR_THE_PARENT, MOST_OF_THE_PARENT)
            });
            let for_the_others =
                framed(&answer.body) + of_the_parent + of_comments.sum::<usize>().max(for_comments);
            let for_the_tries = room.0.saturating_sub(for_the_others).max(MOST_OF_THE_TRIES);
            let mut texts: Vec<_> = shown.earlier_tries.iter().flat_map(Tries::texts).collect();
            for text in &mut texts {
                text.text = unix_lines(&text.text);
            }
            let shares = share_of_each(&texts, for_the_tries);
            for (text, share) in texts.into_iter().zip(shares) {
                let words = room.take(text.source, &text.text, share, &text.how);
                shown.texts_of_earlier_tries.push(words);
            }
            if is_read && !answer.body.trim().is_empty() {
                let source = format!("the body of issue {}, by {}", at.number, who(body_voice));
                let most = room.0.saturating_sub(for_comments);
                let whole_at = api_of_issue(&at);
                shown.body = Some(room.take(
                    source,
                    &unix_lines(&answer.body),
                    most,
                    &read_whole(&whole_at),
                ));
            }
            if let Some((body, url)) = parents_words {
                let source = String::from(
                    "the body of the parent issue, the reason for the request and not work to do",
                );
                let whole_at = url
                    .parse()
                    .map_or_else(|_| url.clone(), |parent: Link| api_of_issue(&parent));
                let most = room.0.saturating_sub(for_comments).min(MOST_OF_THE_PARENT);
                if most >= LEAST_FOR_THE_PARENT {
                    shown.parents_text =
                        Some(room.take(source, &unix_lines(&body), most, &read_whole(&whole_at)));
                } else {
                    shown.why_the_parents_text_is_missing =
                        Some(format!("no room for it here: gh api {whole_at} --jq .body"));
                }
            }
        }
        let mut oldest_shown = None;
        for (n, said) in older.iter().rev() {
            let source = source_of_comment(*n, in_all, said);
            let text = unix_lines(&said.comment.body);
            if oldest_shown.is_some() && !room.has(&source, &text) {
                break;
            }
            let whole_at = api_of_comment(&at, &said.comment.url);
            let most = room.0;
            shown
                .comments
                .shown
                .push(room.take(source, &text, most, &read_whole(&whole_at)));
            oldest_shown = Some(*n);
        }
        shown.comments.shown.reverse();
        shown.comments.older_left_out = older.len() - shown.comments.shown.len();
        shown.comments.read_older_with_before =
            oldest_shown.filter(|_| shown.comments.older_left_out > 0);
        shown
    }
}
