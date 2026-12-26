use std::sync::mpsc;
use std::time::Duration;

use wf::hook::{Event, Moment, sent_by_a_program};

use super::paths::tree_of_ours_around;
use super::{By, Called, Distance, Heard, Judged, Kind, those_called_for};
use crate::checkout::in_checkout;
use crate::guide::Guide;
use crate::personal::ForSession;

pub const KIND: Kind = Kind {
    key: "words",
    fault,
    may_call,
    called_for,
    reaches_a_lane: false,
    is_called_for_by_edits: false,
    is_called_for_by_commands_of_a_lane: false,
    judge,
};

const LONGEST_LOOK_BEFORE_THE_STATE_IS_OPENED: Duration = Duration::from_millis(500);
const JOINS_WORDS_INTO_ONE_NAME: [char; 6] = ['/', '\\', '_', '-', '.', ':'];

struct Word {
    start: usize,
    end: usize,
    plain: String,
}

fn words_of(text: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let mut start = 0;
    for piece in text.split_inclusive(|letter: char| !letter.is_alphanumeric()) {
        let word = piece.trim_end_matches(|letter: char| !letter.is_alphanumeric());
        if !word.is_empty() {
            words.push(Word {
                start,
                end: start + word.len(),
                plain: word.to_lowercase(),
            });
        }
        start += piece.len();
    }
    words
}

pub fn plain(text: &str) -> impl Iterator<Item = String> {
    words_of(text).into_iter().map(|word| word.plain)
}

fn fault(words: &str) -> Option<String> {
    words_of(words)
        .is_empty()
        .then(|| format!("{words:?} holds no letter or digit, so no text can say it"))
}

fn places_of<'said>(
    written: &str,
    said: &'said [Word],
) -> impl Iterator<Item = (usize, usize)> + use<'said> {
    let wanted = words_of(written);
    said.windows(wanted.len().max(1)).filter_map(move |here| {
        let is_said = here
            .iter()
            .map(|word| &word.plain)
            .eq(wanted.iter().map(|word| &word.plain));
        let (first, last) = (here.first()?, here.last()?);
        is_said.then_some((first.start, last.end))
    })
}

pub fn are_said_in<'a>(guide: &Guide, texts: impl IntoIterator<Item = &'a str>) -> bool {
    texts.into_iter().any(|text| {
        let said = words_of(text);
        guide
            .called_for_by(KIND.key)
            .iter()
            .any(|written| places_of(written, &said).next().is_some())
    })
}

fn is_part_of_a_longer_name(text: &str, (start, end): (usize, usize)) -> bool {
    let after = &text[end..];
    let goes_on = after.trim_start_matches(JOINS_WORDS_INTO_ONE_NAME);
    text[..start].ends_with(JOINS_WORDS_INTO_ONE_NAME)
        || (goes_on.len() < after.len() && goes_on.starts_with(char::is_alphanumeric))
}

pub struct Typed {
    whole: String,
    by_hand: String,
    said: Vec<Word>,
    is_by_a_program: bool,
}

impl Typed {
    pub fn read(prompt: &str) -> Typed {
        let by_hand = lane::typed_by_hand(prompt);
        Typed {
            whole: prompt.to_owned(),
            said: words_of(&by_hand),
            by_hand,
            is_by_a_program: sent_by_a_program(prompt),
        }
    }

    fn calls_with(&self, written: &str) -> bool {
        !self.is_by_a_program
            && places_of(written, &self.said)
                .any(|place| !is_part_of_a_longer_name(&self.by_hand, place))
    }
}

fn judge(guide: &Guide, heard: &Heard) -> Judged {
    let words = guide.called_for_by(KIND.key);
    let Heard::Request(typed) = heard else {
        return Judged::HasNoSuchCue;
    };
    if words.is_empty() {
        return Judged::HasNoSuchCue;
    }
    if let Some(written) = words.iter().find(|written| typed.calls_with(written)) {
        return Judged::Calls {
            by: By::Words(written.clone()),
            distance: Distance::default(),
        };
    }
    if typed.is_by_a_program {
        return Judged::DoesNot(String::from(
            "the request begins as one a program sends, and none of those brings a guide",
        ));
    }
    let anywhere = words_of(&typed.whole);
    let in_vain = words
        .iter()
        .find(|written| places_of(written, &anywhere).next().is_some());
    Judged::DoesNot(match in_vain {
        Some(written) => format!(
            "the request has {written:?} only as part of a longer name, or in a code block, a quote or pasted text"
        ),
        None => format!("the request says none of its words: {}", words.join(", ")),
    })
}

fn may_call(event: &Event) -> bool {
    if !matches!(event.moment, Moment::PromptSent { .. }) {
        return false;
    }
    let (sender, calls) = mpsc::channel();
    let event = event.clone();
    std::thread::spawn(move || {
        let calls_for_none = called_for(&event).is_ok_and(|called| called.is_empty());
        let _ = sender.send(!calls_for_none);
    });
    calls
        .recv_timeout(LONGEST_LOOK_BEFORE_THE_STATE_IS_OPENED)
        .unwrap_or(true)
}

fn called_for(event: &Event) -> anyhow::Result<Vec<Called>> {
    let Moment::PromptSent { prompt } = &event.moment else {
        return Ok(Vec::new());
    };
    if sent_by_a_program(prompt) {
        return Ok(Vec::new());
    }
    let Some(tree) = tree_of_ours_around(&event.folder) else {
        return Ok(Vec::new());
    };
    let mut guides = in_checkout(tree.folder())?.guides;
    guides.extend(ForSession::at(event.step).beside(&tree));
    Ok(called_for_by(prompt, guides))
}

fn called_for_by(prompt: &str, guides: Vec<Guide>) -> Vec<Called> {
    let heard = Heard::Request(Typed::read(prompt));
    those_called_for(guides, |guide| judge(guide, &heard))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn calls(prompt: &str) -> bool {
        let text = "+++\ncue = \"a\"\nwords = [\"release\", \"oversee a run\"]\n+++\nb";
        let guide = Guide::read(Path::new("guides/a.md"), text).unwrap();
        !called_for_by(prompt, vec![guide]).is_empty()
    }

    #[test]
    fn a_prompt_calls_for_a_guide_with_whole_words_that_stand_on_their_own() {
        for prompt in [
            "release",
            "Cut a Release.",
            "é: the **release**, then?",
            "What about the release: is it out?",
            "(release)",
            "Run `release` now",
            "Not target/release but a release",
            "Please OVERSEE a\nrun...",
            "- oversee a run/",
        ] {
            assert!(calls(prompt), "{prompt:?}");
        }
        for prompt in [
            "",
            "It was released",
            "prerelease",
            "ls target/release",
            "ls target/release/wf",
            "cd release/bin",
            "cargo build --release",
            "read release.md and release-notes and cut_release",
            "call crate::release::cut",
            "https://example.com/release",
            "a run to oversee",
            "oversee run",
            "oversee a runner",
        ] {
            assert!(!calls(prompt), "{prompt:?}");
        }
    }

    #[test]
    fn words_in_what_a_person_pasted_call_for_nothing() {
        for prompt in [
            "Why?\n\n```\ncut a release\n```\n",
            "Why?\n\n~~~text\ncut a release",
            "Why?\n\n    cut a release\n",
            "> cut a release\n\nWhy?",
            "<pasted_content id=\"a\">\ncut a release\n</pasted_content>",
            "2026-01-02T03:04:05Z INFO cut a release",
        ] {
            assert!(!calls(prompt), "{prompt:?}");
        }
    }
}
