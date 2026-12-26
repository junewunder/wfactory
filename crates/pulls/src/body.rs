use std::fmt::Write as _;
use std::ops::Range;

use anyhow::bail;
use sha2::{Digest, Sha256};

use crate::headings::{Heading, headings, is_named, without_comments};

pub const CHECKED_STARTS: &str = "<!-- wf:checked -->";
pub const CHECKED_ENDS: &str = "<!-- /wf:checked -->";
pub const LEFT_STARTS: &str = "<!-- wf:left -->";
pub const LEFT_ENDS: &str = "<!-- /wf:left -->";
const STARTS_END: &str = " -->";
const TEXT: Marks = Marks {
    starts: "<!-- wf:text ",
    ends: "<!-- /wf:text -->",
};
const CLOSING: Marks = Marks {
    starts: "<!-- wf:closes ",
    ends: "<!-- /wf:closes -->",
};
const MARKS: [&str; 2] = ["<!-- wf:", "<!-- /wf:"];
const WRITTEN_FOR: &str = "<!-- wf:written-for ";
const FORKED_AT: &str = " from ";
const LETTERS_OF_A_COMMIT: [usize; 2] = [40, 64];
const LETTERS_OF_A_DIGEST: usize = 12;

struct Marks {
    starts: &'static str,
    ends: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub line: String,
    pub heading: String,
    pub own: String,
    pub text: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Merged {
    pub body: String,
    pub left_as_they_were: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenFor {
    pub commit: String,
    pub fork_point: String,
}

struct TextOfWf {
    whole: Range<usize>,
    inner: Range<usize>,
    is_as_written: bool,
}

pub fn holds_a_mark(text: &str) -> bool {
    MARKS.iter().any(|mark| text.contains(mark))
}

pub fn digest(text: &str) -> String {
    let hash = Sha256::digest(text.trim().as_bytes());
    let mut digest = hash.iter().fold(String::new(), |mut digest, byte| {
        let _ = write!(digest, "{byte:02x}");
        digest
    });
    digest.truncate(LETTERS_OF_A_DIGEST);
    digest
}

impl Marks {
    fn around(&self, text: &str) -> String {
        let text = text.trim();
        format!(
            "{}{}{STARTS_END}\n\n{text}\n\n{}",
            self.starts,
            digest(text),
            self.ends
        )
    }

    fn found_in(&self, body: &str) -> Vec<TextOfWf> {
        let mut found = Vec::new();
        let mut read = 0;
        while let Some(start) = body[read..].find(self.starts).map(|at| read + at) {
            let named = start + self.starts.len();
            read = named;
            let Some(length) = body[named..].find(STARTS_END) else {
                break;
            };
            let inner = named + length + STARTS_END.len();
            let Some(ends) = body[inner..].find(self.ends).map(|at| inner + at) else {
                break;
            };
            if body[inner..ends].contains(self.starts) {
                continue;
            }
            read = ends + self.ends.len();
            found.push(TextOfWf {
                whole: start..read,
                is_as_written: body[named..named + length] == digest(&body[inner..ends]),
                inner: inner..ends,
            });
        }
        found
    }
}

fn part_between(body: &str, starts: &str, ends: &str) -> anyhow::Result<Option<Range<usize>>> {
    let count = |mark: &str| body.matches(mark).count();
    match (count(starts), count(ends)) {
        (0, 0) => return Ok(None),
        (1, 1) => {}
        _ => bail!(
            "the description has {starts} or {ends} without the other, or more than once, so where wf's part ends cannot be told: take these markers and what stands between them out of it, then make the same call again"
        ),
    }
    let end = body.find(ends).map(|at| at + ends.len());
    match (body.find(starts), end) {
        (Some(start), Some(end)) if start < end => Ok(Some(start..end)),
        _ => bail!(
            "the description has {ends} before {starts}: take both markers out of it, then make the same call again"
        ),
    }
}

fn checked_part(body: &str) -> anyhow::Result<Option<Range<usize>>> {
    part_between(body, CHECKED_STARTS, CHECKED_ENDS)
}

pub fn left_part(body: &str) -> anyhow::Result<Option<Range<usize>>> {
    part_between(body, LEFT_STARTS, LEFT_ENDS)
}

fn parts_of_wf(body: &str) -> anyhow::Result<Vec<Range<usize>>> {
    let parts = [checked_part(body)?, left_part(body)?];
    Ok(parts.into_iter().flatten().collect())
}

fn end_of_the_texts(body: &str, parts: &[Range<usize>]) -> usize {
    parts
        .iter()
        .map(|part| part.start)
        .min()
        .unwrap_or(body.len())
}

pub fn put_before_the_checked_part(body: &mut String, block: &str) -> anyhow::Result<()> {
    let end = checked_part(body)?.map_or(body.len(), |part| part.start);
    put(body, end, block);
    Ok(())
}

pub fn outside_the_checked_part(body: &str) -> String {
    match checked_part(body) {
        Ok(Some(part)) => format!("{}\n\n{}", &body[..part.start], &body[part.end..]),
        Ok(None) | Err(_) => body.to_owned(),
    }
}

impl WrittenFor {
    fn line(&self) -> String {
        format!(
            "{WRITTEN_FOR}{}{FORKED_AT}{}{STARTS_END}",
            self.commit, self.fork_point
        )
    }

    fn read_in(part: &str) -> Option<WrittenFor> {
        let (_, rest) = part.split_once(WRITTEN_FOR)?;
        let (commit, fork_point) = rest.split_once(STARTS_END)?.0.split_once(FORKED_AT)?;
        let is_a_commit = |named: &str| {
            LETTERS_OF_A_COMMIT.contains(&named.len())
                && named.bytes().all(|byte| byte.is_ascii_hexdigit())
        };
        (is_a_commit(commit) && is_a_commit(fork_point)).then(|| WrittenFor {
            commit: commit.to_owned(),
            fork_point: fork_point.to_owned(),
        })
    }
}

pub fn written_for(body: &str) -> Option<WrittenFor> {
    let part = checked_part(body).ok()??;
    WrittenFor::read_in(&body[part])
}

fn checked_block(checked: &str, written: Option<&WrittenFor>) -> String {
    let checked = checked.replace("<!--", "<! --");
    let written = written.map(|written| format!("{}\n\n", written.line()));
    format!(
        "{CHECKED_STARTS}\n\n{}{}\n\n{CHECKED_ENDS}",
        written.unwrap_or_default(),
        checked.trim()
    )
}

pub fn with_the_checks_renewed(existing: &str, checked: &str) -> anyhow::Result<Option<String>> {
    let Some(part) = checked_part(existing)? else {
        return Ok(None);
    };
    let block = checked_block(checked, written_for(existing).as_ref());
    let mut body = existing.to_owned();
    body.replace_range(part, &block);
    Ok(Some(body))
}

pub fn put(body: &mut String, at: usize, block: &str) {
    let (before, after) = (body[..at].trim_end(), body[at..].trim_start());
    let joined: Vec<&str> = [before, block, after]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    *body = joined.join("\n\n");
}

fn headings_of_the_page(body: &str, texts: &[TextOfWf], parts: &[Range<usize>]) -> Vec<Heading> {
    let of_wf = |at: usize| {
        texts.iter().any(|text| text.whole.contains(&at))
            || parts.iter().any(|part| part.contains(&at))
    };
    let mut found = headings(body);
    found.retain(|heading| !of_wf(heading.at.start));
    found
}

fn says_only(text: &str, own: &str) -> bool {
    let text = without_comments(text);
    let text = text.trim();
    text.is_empty() || text == own.trim()
}

fn lines_a_reader_sees(text: &str) -> Vec<String> {
    let mut text = text.to_owned();
    for closing in CLOSING.found_in(&text).into_iter().rev() {
        text.replace_range(closing.whole, "");
    }
    without_comments(&text)
        .trim()
        .lines()
        .map(|line| line.trim_end().to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

impl Merged {
    fn set(&mut self, part: &Part, earlier: usize) -> anyhow::Result<()> {
        let body = &mut self.body;
        let texts = TEXT.found_in(body);
        let of_wf = parts_of_wf(body)?;
        let page = headings_of_the_page(body, &texts, &of_wf);
        let found = page
            .iter()
            .enumerate()
            .filter(|(_, heading)| is_named(&heading.says, &part.heading))
            .nth(earlier);
        let Some((at, heading)) = found else {
            let block = match &part.text {
                Some(text) => format!("{}\n\n{}", part.line, TEXT.around(text)),
                None => part.line.clone(),
            };
            let end = end_of_the_texts(body, &of_wf);
            put(body, end, &block);
            return Ok(());
        };
        let Some(text) = &part.text else {
            return Ok(());
        };
        let starts = heading.at.end;
        let after = &page[at + 1..];
        let of_wf = of_wf
            .iter()
            .map(|part| part.start)
            .filter(|start| *start >= starts)
            .min();
        let ends_before = |next: Option<&Heading>| {
            let next = next.map(|next| next.at.start);
            next.into_iter().chain(of_wf).min().unwrap_or(body.len())
        };
        let ends = ends_before(after.first());
        let ends_with_those_below =
            ends_before(after.iter().find(|next| next.level <= heading.level));
        let stands_in =
            |place: Range<usize>| lines_a_reader_sees(&body[place]) == lines_a_reader_sees(text);
        let stands_there = stands_in(starts..ends) || stands_in(starts..ends_with_those_below);
        let written = texts
            .iter()
            .find(|text| (starts..ends).contains(&text.whole.start));
        match written {
            Some(written) if written.is_as_written => {
                body.replace_range(written.whole.clone(), &TEXT.around(text));
            }
            Some(written) => {
                if !stands_there && !stands_in(written.inner.clone()) {
                    self.left_as_they_were.push(part.heading.clone());
                }
            }
            None if says_only(&body[starts..ends], &part.own) => {
                body.replace_range(starts..ends, "\n\n");
                put(body, starts, &TEXT.around(text));
            }
            None => {
                if !stands_there {
                    self.left_as_they_were.push(part.heading.clone());
                }
            }
        }
        Ok(())
    }

    pub fn close_with(
        &mut self,
        line: &str,
        is_closed_in: impl Fn(&str) -> bool,
    ) -> anyhow::Result<()> {
        let mut at = None;
        for written in CLOSING.found_in(&self.body).into_iter().rev() {
            if written.is_as_written {
                let start = written.whole.start;
                self.body.replace_range(written.whole, "");
                at = Some(self.body[..start].trim_end().len());
                put(&mut self.body, start, "");
            }
        }
        if is_closed_in(&self.body) {
            return Ok(());
        }
        let end = end_of_the_texts(&self.body, &parts_of_wf(&self.body)?);
        put(&mut self.body, at.unwrap_or(end), &CLOSING.around(line));
        Ok(())
    }
}

pub fn merged(
    existing: &str,
    parts: &[Part],
    checked: &str,
    written_now: impl FnOnce() -> Option<WrittenFor>,
) -> anyhow::Result<Merged> {
    let mut merged = Merged {
        body: existing.replace("\r\n", "\n").trim().to_owned(),
        left_as_they_were: Vec::new(),
    };
    parts_of_wf(&merged.body)?;
    for (at, part) in parts.iter().enumerate() {
        let earlier = parts[..at]
            .iter()
            .filter(|earlier| is_named(&earlier.heading, &part.heading))
            .count();
        merged.set(part, earlier)?;
    }
    let written = match merged.left_as_they_were.is_empty() {
        true => written_now(),
        false => written_for(&merged.body),
    };
    let block = checked_block(checked, written.as_ref());
    match checked_part(&merged.body)? {
        Some(part) => merged.body.replace_range(part, &block),
        None => {
            let end = merged.body.len();
            put(&mut merged.body, end, &block);
        }
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::{CHECKED_ENDS, CHECKED_STARTS, Part, merged};

    fn part(heading: &str, text: &str) -> Part {
        Part {
            line: format!("## {heading}"),
            heading: heading.to_owned(),
            own: String::from("- [ ] tests"),
            text: Some(text.to_owned()),
        }
    }

    #[test]
    fn a_text_wf_wrote_is_renewed_and_one_a_person_touched_is_left() {
        let first = merged(
            "",
            &[part("What", "Old"), part("Why", "Since")],
            "red",
            || None,
        )
        .unwrap_or_else(|_| unreachable!());
        let touched = first
            .body
            .replace("Since", "Since\n\nA person's word")
            .replace("## Why", "Said between\n\n## Why")
            .replace('\n', "\r\n");
        let again = merged(
            &touched,
            &[part("What", "## New\n\nNew"), part("Why", "Now")],
            "green",
            || None,
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(again.left_as_they_were, ["Why"]);
        for kept in ["A person's word", "Said between", "## New\n\nNew", "green"] {
            assert!(again.body.contains(kept), "{kept}: {}", again.body);
        }
        for gone in ["Old", "red", "Now", "\r"] {
            assert!(!again.body.contains(gone), "{gone}: {}", again.body);
        }
        let third = merged(&again.body, &[part("What", "Last")], "green", || None)
            .unwrap_or_else(|_| unreachable!());
        assert!(!third.body.contains("New"), "{}", third.body);
        assert_eq!(third.body.matches("## What").count(), 1);
    }

    #[test]
    fn an_unfilled_template_is_filled_and_a_filled_one_is_left() {
        let body = "## What\n\n<!-- say it -->\n\n## Why\n- [ ] tests\n\n## How\n\nBy hand";
        let parts = [part("What", "It"), part("Why", "So"), part("How", "No")];
        let filled = merged(body, &parts, "green", || None).unwrap_or_else(|_| unreachable!());
        assert_eq!(filled.left_as_they_were, ["How"]);
        let order: Vec<Option<usize>> = [
            "## What",
            "It",
            "## Why",
            "So",
            "## How",
            "By hand",
            CHECKED_STARTS,
            "green",
            CHECKED_ENDS,
        ]
        .iter()
        .map(|said| filled.body.find(said))
        .collect();
        assert!(
            order.is_sorted() && order.iter().all(Option::is_some),
            "{}",
            filled.body
        );
        assert!(!filled.body.contains("say it") && !filled.body.contains("- [ ]"));
    }

    #[test]
    fn a_description_with_half_of_the_markers_is_refused() {
        let refused = merged(&format!("a\n{CHECKED_STARTS}\nb"), &[], "green", || None);
        assert!(refused.is_err_and(|why| why.to_string().contains("markers")));
    }
}
