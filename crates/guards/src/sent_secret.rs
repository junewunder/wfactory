use std::path::{Path, PathBuf};

use secrets::{Secrets, sure_secrets_in};
use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, AtGit, Example, Examples, Found, Guard, InGit, Pattern,
    WhatRan,
};

use crate::in_time::in_time;
use crate::sent_out::{
    Call, Moment, Place, Text, each_text_git_sends, each_text_sent_out, may_send_out,
};

const NAMED_AT_MOST: usize = 5;
const FILES_OF_SECRETS: [&str; 7] = [
    ".env",
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    ".netrc",
    ".pgpass",
];
const ENV_FILE_FOR: &str = ".env.";
const SHOWS_WHAT_TO_SET: [&str; 6] = ["example", "sample", "template", "dist", "defaults", "test"];
const REPLACE_THE_KEY: &str = "If it was ever pushed or posted, replace the key as well, since whoever saw it can still use it. If it is a value made up for a test, a person can add it to the test values this guard knows, in the factory's code.";
const KEEP_IT_OUT: &str = "Keep a secret in a file git ignores or in the environment, and read git diff --cached before a commit and the text before you post it.";

pub trait TestValues {
    const KNOWN: &'static [&'static str];
}

struct NoneKnown;

impl TestValues for NoneKnown {
    const KNOWN: &'static [&'static str] = &[];
}

pub fn guard() -> Guard {
    guard_knowing::<NoneKnown>()
}

pub fn guard_knowing<V: TestValues>() -> Guard {
    Guard {
        name: String::from("sent-secret"),
        stops: Pattern::Where(|asked| {
            asked
                .ran()
                .iter()
                .any(|ran| may_send_out(&ran.program, &ran.args))
        }),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from("This would send out a password, token or private key."),
            instead: format!("Take it out first. {REPLACE_THE_KEY}"),
        },
        examples: Examples {
            stopped: [
                "git commit -m 'Fix the login'",
                "git add . && git commit -qam x",
                "git -C a push origin HEAD",
                "bash -c 'git push'",
                "gh issue create --title a --body-file notes.md",
                "gh -R owner/name pr comment 5 --body \"$(cat notes.md)\"",
                "gh release create v1 --notes a",
                "gh gist create notes.md",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git status",
                "git add .",
                "git log --grep push",
                "echo git push",
                "gh issue list",
                "gh pr view 5",
                "gh pr checkout 5",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(looks::<V>),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(looks_after::<V>)),
        at_git: Some(AtGit {
            looks: looks_at_git::<V>,
            refuses_a_person: true,
        }),
    }
}

fn looks<V: TestValues>(asked: &Asked<'_>, _: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    let looked = within_the_time(asked, |call| looked(call, V::KNOWN));
    Ok(looked.unwrap_or_else(|error| Some(not_fully_read(&[format!("{error:#}")]))))
}

fn looks_at_git<V: TestValues>(in_git: &InGit) -> anyhow::Result<Option<Found>> {
    let look = {
        let in_git = in_git.clone();
        move |stops_by| {
            found_in(told_by(V::KNOWN, |take| {
                each_text_git_sends(&in_git, stops_by, take)
            }))
        }
    };
    let looked = match in_git.answer_by {
        Some(by) => in_time(
            by.saturating_duration_since(os::call_began()),
            move |stops_by| look(Some(stops_by)),
        ),
        None => look(None),
    };
    Ok(looked.unwrap_or_else(|error| Some(not_fully_read(&[format!("{error:#}")]))))
}

fn looks_after<V: TestValues>(
    asked: &Asked<'_>,
    _: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    let looked = within_the_time(asked, |call| looked_after(call, V::KNOWN));
    Ok(looked.unwrap_or_else(|error| Some(may_have_sent_unread(&[format!("{error:#}")]))))
}

fn within_the_time<T: Send + 'static>(
    asked: &Asked<'_>,
    look: impl FnOnce(&mut Call) -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let command = asked.command().unwrap_or_default().to_owned();
    let with_scripts = asked.command_and_scripts().unwrap_or_default();
    let its_scripts = with_scripts.strip_prefix(&command).unwrap_or_default();
    let mut call = Call {
        moment: Moment::BeforeItRuns,
        its_scripts: its_scripts.trim_start_matches('\n').to_owned(),
        command,
        ran: asked.ran_in_folders(),
        written: asked
            .written_files()
            .into_iter()
            .map(Path::to_path_buf)
            .collect(),
        index: None,
        stops_by: None,
    };
    match asked.time_left() {
        Some(left) => in_time(left, move |stops_by| {
            call.stops_by = Some(stops_by);
            look(&mut call)
        }),
        None => look(&mut call),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Told {
    what: String,
    place: Place,
    line: Option<usize>,
}

impl Told {
    fn in_words(&self) -> String {
        let Told { what, place, line } = self;
        match line {
            Some(line) => format!("{what} in {place}, line {line}"),
            None => format!("{place}, {what}"),
        }
    }
}

fn looked(call: &Call, known: &[&str]) -> anyhow::Result<Option<Found>> {
    found_in(told_of(call, known))
}

fn found_in(
    (told, not_read): (Vec<Told>, anyhow::Result<Vec<String>>),
) -> anyhow::Result<Option<Found>> {
    if !told.is_empty() {
        return Ok(Some(refused(&told)));
    }
    let not_read = not_read?;
    Ok((!not_read.is_empty()).then(|| not_fully_read(&not_read)))
}

fn looked_after(call: &mut Call, known: &[&str]) -> anyhow::Result<Option<WhatRan>> {
    call.moment = Moment::AfterItSent;
    let (sent, sent_unread) = told_of(call, known);
    call.moment = Moment::AfterItCommitted;
    let (mut committed, committed_unread) = told_of(call, known);
    committed.retain(|told| !sent.contains(told));
    if !sent.is_empty() || !committed.is_empty() {
        return Ok(Some(may_have_sent(&sent, &committed)));
    }
    let mut not_read = sent_unread?;
    not_read.extend(committed_unread?);
    Ok((!not_read.is_empty()).then(|| may_have_sent_unread(&not_read)))
}

fn told_of(call: &Call, known: &[&str]) -> (Vec<Told>, anyhow::Result<Vec<String>>) {
    told_by(known, |take| each_text_sent_out(call, take))
}

fn told_by(
    known: &[&str],
    each_text: impl FnOnce(&mut dyn FnMut(Text)) -> anyhow::Result<Vec<String>>,
) -> (Vec<Told>, anyhow::Result<Vec<String>>) {
    let mut told: Vec<Told> = Vec::new();
    let not_read = each_text(&mut |text| {
        for found in secrets_told(&text, known) {
            if !told.contains(&found) {
                told.push(found);
            }
        }
    });
    (told, not_read)
}

fn secrets_told(text: &Text, known: &[&str]) -> Vec<Told> {
    let by_its_name = match &text.place {
        Place::File { path, .. } if is_a_file_of_secrets(path) => Some(Told {
            what: String::from("a file that by its name holds secrets"),
            place: text.place.clone(),
            line: None,
        }),
        _ => None,
    };
    let by_their_shape = sure_secrets_in(&text.text)
        .into_iter()
        .filter(|found| {
            let secret = &text.text[found.at.clone()];
            !known.iter().any(|known| known.contains(secret.trim()))
        })
        .map(|found| Told {
            what: found.kind.to_string(),
            place: text.place.clone(),
            line: Some(text.first_line + found.lines_before),
        });
    by_its_name.into_iter().chain(by_their_shape).collect()
}

fn is_a_file_of_secrets(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    FILES_OF_SECRETS.contains(&name.as_str())
        || name.strip_prefix(ENV_FILE_FOR).is_some_and(|rest| {
            !rest
                .split('.')
                .any(|part| SHOWS_WHAT_TO_SET.contains(&part))
        })
}

fn all_named(told: &[Told]) -> String {
    let mut named: Vec<String> = told
        .iter()
        .take(NAMED_AT_MOST)
        .map(Told::in_words)
        .collect();
    if told.len() > NAMED_AT_MOST {
        named.push(format!("and {} more", told.len() - NAMED_AT_MOST));
    }
    named.join("; ")
}

fn refused(told: &[Told]) -> Found {
    let is_in_an_earlier_commit = told.iter().any(|told| {
        matches!(
            told.place,
            Place::File {
                commit: Some(_),
                ..
            } | Place::MessageOfACommit(Some(_))
        )
    });
    let way_out = if is_in_an_earlier_commit {
        "Take it out of the commit named, by amending it or by making the commits again without it: a later commit that removes it still sends the earlier one along."
    } else {
        "Take it out of the commit or the text, and keep it in a file git ignores or in the environment."
    };
    Found {
        answer: Answer::Refuse,
        advice: Advice {
            reason: Secrets::default().hide(&format!("This would send out: {}.", all_named(told))),
            instead: format!("{way_out} {REPLACE_THE_KEY}"),
        },
    }
}

fn may_have_sent(sent: &[Told], committed: &[Told]) -> WhatRan {
    let mut happened = Vec::new();
    let mut undo = Vec::new();
    if !sent.is_empty() {
        happened.push(format!("This may have sent out: {}.", all_named(sent)));
        undo.push("Tell the person now that the key has to be replaced, since whoever saw it can still use it. Taking the text back out of where it went does not make the key safe again.");
    }
    if !committed.is_empty() {
        happened.push(format!(
            "The newest commits here, which this call may have made, hold: {}.",
            all_named(committed)
        ));
        undo.push("Before anything is pushed, take it out of the commit named, by amending it or by making the commits again without it: a later commit that removes it still sends the earlier one along. If that commit was ever pushed, the key has to be replaced as well.");
    }
    undo.push("If it is a value made up for a test, a person can add it to the test values this guard knows, in the factory's code.");
    WhatRan {
        happened: Secrets::default().hide(&happened.join(" ")),
        undo: undo.join(" "),
        next_time: String::from(KEEP_IT_OUT),
    }
}

fn may_have_sent_unread(why: &[String]) -> WhatRan {
    WhatRan {
        happened: Secrets::default().hide(&format!(
            "What this committed or sent out was not fully read for passwords, tokens and private keys: {}.",
            on_one_line(why)
        )),
        undo: String::from(
            "Nothing was found in the part that was read. Look through the rest yourself, and tell the person of any key that has gone out, since it has to be replaced.",
        ),
        next_time: String::from(KEEP_IT_OUT),
    }
}

fn on_one_line(why: &[String]) -> String {
    let why = why.join("; ");
    why.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn not_fully_read(why: &[String]) -> Found {
    let why = on_one_line(why);
    Found {
        answer: Answer::Warn,
        advice: Advice {
            reason: Secrets::default().hide(&format!(
                "What this sends out was not fully read for passwords, tokens and private keys: {why}."
            )),
            instead: String::from(
                "Nothing was found in the part that was read. Look through the rest yourself, and replace any key that has gone out.",
            ),
        },
    }
}

#[cfg(test)]
mod tests;
