use std::collections::BTreeSet;
use std::path::Path;

use crate::github_ask::{MAY_HOLD_OTHERS_WORDS, ROOM_FOR_FRAMES, count_of, on_one_line};
use crate::remarks::{Remark, RemarkThread, Remarks, remarks};
use crate::words::LEFT_OUT;
use crate::{Error, Gh, ToolAnswer};

const OPEN: &str = "open";
const RESOLVED: &str = "resolved";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Turn {
    among_the_resolved: bool,
    nth_heard: usize,
}

struct ThreadSeen<'a> {
    thread: &'a RemarkThread,
    heard: Vec<(usize, &'a Remark)>,
    left_out: usize,
}

struct Comment<'a> {
    turn: Turn,
    remark: &'a Remark,
    under: &'a ThreadSeen<'a>,
}

struct Page {
    text: String,
    comments: usize,
    bytes_cut_from_its_only_comment: usize,
}

fn standing(is_resolved: bool) -> &'static str {
    if is_resolved { RESOLVED } else { OPEN }
}

impl Turn {
    fn named_by(after: &str, said: &Remarks) -> Option<Turn> {
        let (standing, id) = after.split_once(' ')?;
        let among_the_resolved = match standing {
            OPEN => false,
            RESOLVED => true,
            _ => return None,
        };
        let nth_heard = said
            .heard
            .iter()
            .position(|remark| remark.id == id && remark.place.thread().is_some())?;
        Some(Turn {
            among_the_resolved,
            nth_heard,
        })
    }
}

impl ThreadSeen<'_> {
    fn open_first(said: &Remarks) -> Vec<ThreadSeen<'_>> {
        let mut seen: Vec<ThreadSeen> = Vec::new();
        let heard = said
            .heard
            .iter()
            .enumerate()
            .map(|(nth, remark)| (&remark.place, Some((nth, remark))));
        let left_out = said.left_out.iter().map(|place| (place, None));
        for (thread, remark) in heard
            .chain(left_out)
            .filter_map(|(place, remark)| Some((place.thread()?, remark)))
        {
            let at = match seen.iter().position(|one| one.thread.id == thread.id) {
                Some(at) => at,
                None => {
                    seen.push(ThreadSeen {
                        thread,
                        heard: Vec::new(),
                        left_out: 0,
                    });
                    seen.len() - 1
                }
            };
            match remark {
                Some(remark) => seen[at].heard.push(remark),
                None => seen[at].left_out += 1,
            }
        }
        seen.sort_by_key(|one| one.thread.is_resolved);
        seen
    }

    fn head(&self) -> String {
        let RemarkThread {
            id,
            path_if_its_names_are_read,
            line,
            is_resolved,
            is_outdated,
        } = self.thread;
        let mut head = match path_if_its_names_are_read {
            Some(path) => on_one_line(path),
            None => format!("({LEFT_OUT} the file's name)"),
        };
        if let Some(line) = line {
            head.push_str(&format!(":{line}"));
        }
        head.push_str(&format!(", {}", standing(*is_resolved)));
        if *is_outdated {
            head.push_str(", outdated: a later push changed that place");
        }
        head.push_str(&format!(", thread {id}"));
        if self.left_out > 0 {
            head.push_str(&format!(
                ", {LEFT_OUT} {}",
                count_of(self.left_out, "comment")
            ));
        }
        head
    }
}

impl Comment<'_> {
    fn shown(&self) -> String {
        let remark = self.remark;
        let by = match &remark.author {
            Some(author) if author.is_an_app => format!("{} (app)", author.login),
            Some(author) => author.login.clone(),
            None => String::from("a deleted account"),
        };
        let mut shown = format!("\n  {by}, {}, {}", remark.at, remark.url);
        for line in remark.text.lines() {
            shown.push_str(&format!("\n    {line}"));
        }
        shown
    }

    fn named_as_after(&self) -> String {
        let standing = standing(self.turn.among_the_resolved);
        format!("{standing} {}", self.remark.id)
    }
}

fn bytes_once_escaped(c: char) -> usize {
    if c.is_control() && !matches!(c, '\n' | '\t') {
        c.escape_default().count()
    } else {
        c.len_utf8()
    }
}

fn beginning_within(text: &str, room: usize) -> &str {
    let mut taken = 0;
    let end = text.char_indices().find(|(_, c)| {
        taken += bytes_once_escaped(*c);
        taken > room
    });
    end.map_or(text, |(at, _)| &text[..at])
}

impl Page {
    fn of(comments: &[Comment], room: usize) -> Page {
        let mut page = Page {
            text: String::new(),
            comments: 0,
            bytes_cut_from_its_only_comment: 0,
        };
        let mut left = room;
        let mut under = None;
        for comment in comments {
            let thread = comment.under.thread.id.as_str();
            let mut more = String::new();
            if under != Some(thread) {
                if page.comments > 0 {
                    more.push_str("\n\n");
                }
                more.push_str(&comment.under.head());
            }
            more.push_str(&comment.shown());
            let fits = beginning_within(&more, left);
            let cut = more.len() - fits.len();
            if cut > 0 && page.comments > 0 {
                break;
            }
            page.text.push_str(fits);
            page.comments += 1;
            if cut > 0 {
                page.bytes_cut_from_its_only_comment = cut;
                break;
            }
            left -= fits.chars().map(bytes_once_escaped).sum::<usize>();
            under = Some(thread);
        }
        page
    }
}

fn how_to_go_on(number: u64, last: &Comment, rest: &[Comment]) -> String {
    let threads = |open_only: bool| {
        let ids: BTreeSet<&str> = rest
            .iter()
            .map(|comment| comment.under.thread)
            .filter(|thread| !(open_only && thread.is_resolved))
            .map(|thread| thread.id.as_str())
            .collect();
        ids.len()
    };
    format!(
        "\nNot everything fits in one answer: {} in {} follow, {} of these threads open. To read on, ask again with kind threads, number {number} and after \"{}\".",
        count_of(rest.len(), "comment"),
        count_of(threads(false), "thread"),
        threads(true),
        last.named_as_after(),
    )
}

pub(crate) fn threads(
    gh: &Gh,
    dir: &Path,
    number: u64,
    after: Option<&str>,
    room: usize,
) -> Result<ToolAnswer, Error> {
    let said = remarks(gh, dir, number)?;
    let after = after
        .map(|after| {
            Turn::named_by(after, &said).ok_or_else(|| Error::NoSuchThreadComment {
                number,
                after: after.to_owned(),
            })
        })
        .transpose()?;
    let seen = ThreadSeen::open_first(&said);
    let open = seen.iter().filter(|one| !one.thread.is_resolved);
    let outdated = open.clone().filter(|one| one.thread.is_outdated).count();
    let mut own = format!(
        "Pull request {number} has {} on its files: {} open, {outdated} of them outdated, and {} resolved. Open ones come first.",
        count_of(seen.len(), "thread"),
        open.clone().count(),
        seen.len() - open.count(),
    );
    let left_out: usize = seen.iter().map(|one| one.left_out).sum();
    if left_out > 0 {
        let unheard = seen.iter().filter(|one| one.heard.is_empty()).count();
        own.push_str(&format!(
            "\n{LEFT_OUT}: {} in these threads, since other accounts wrote or edited them. Threads with nothing else, not shown: {unheard}",
            count_of(left_out, "comment"),
        ));
    }
    if seen
        .iter()
        .any(|one| one.thread.path_if_its_names_are_read.is_none())
    {
        own.push_str(&format!(
            "\n{LEFT_OUT}: the names of its files, since {MAY_HOLD_OTHERS_WORDS}"
        ));
    }
    let comments: Vec<Comment> = seen
        .iter()
        .flat_map(|under| {
            under.heard.iter().map(move |(nth_heard, remark)| Comment {
                turn: Turn {
                    among_the_resolved: under.thread.is_resolved,
                    nth_heard: *nth_heard,
                },
                remark,
                under,
            })
        })
        .filter(|comment| Some(comment.turn) > after)
        .collect();
    let page = Page::of(&comments, room.saturating_sub(ROOM_FOR_FRAMES));
    let (shown, rest) = comments.split_at(page.comments);
    let Some(last) = shown.last() else {
        return Ok(ToolAnswer::from(own));
    };
    if page.bytes_cut_from_its_only_comment > 0 {
        own.push_str(&format!(
            "\nThe comment below is too long for one answer: its last {} are only at {}",
            count_of(page.bytes_cut_from_its_only_comment, "byte"),
            last.remark.url,
        ));
    }
    if !rest.is_empty() {
        own.push_str(&how_to_go_on(number, last, rest));
    }
    Ok(ToolAnswer::from(own).outside(
        format!("the threads on the files of pull request {number}"),
        page.text,
    ))
}
