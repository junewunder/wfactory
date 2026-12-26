use std::fmt;
use std::path::Path;

use together::Session;
use wf::hook::{Answer, App, Event, Handler, Moment, StartedBy, StateDir};
use wf::{Factory, Hand};

use crate::command::{Maker, NOW, SESSIONS, SHOW, transcript_of};
use crate::evidence::{Evidence, Verdict};
use crate::make::Gathered;

pub const AFTER_COMPACTION: &str = "facts after a compaction";
pub const MOST_WORDS: usize = 400;
pub const FEWEST_WORDS: usize = 120;
const WORDS_OF_AN_EARLIER_MESSAGE: usize = 30;
const LETTERS_COUNTED_AS_ONE_WORD: usize = 24;
const INTRODUCTION: &str = "This conversation was compacted. These facts of this session come from its transcript and git, not from the summary.";

pub fn register_after_compaction(factory: Factory) -> Factory {
    register_after_compaction_within::<MOST_WORDS>(factory)
}

pub fn register_after_compaction_within<const WORDS: usize>(factory: Factory) -> Factory {
    const {
        assert!(
            WORDS >= FEWEST_WORDS,
            "Give register_after_compaction_within at least FEWEST_WORDS: fewer do not hold the counts of what is left out"
        );
    }
    factory.on_hook_where(
        AFTER_COMPACTION,
        is_concerned_by,
        Handler::WithoutStore(tell_the_facts::<WORDS>),
    )
}

fn is_concerned_by(event: &Event, _: &StateDir) -> bool {
    let of_a_lane = event.step.is_some() || std::env::var_os(lane::WF_UNIT).is_some();
    event.moment == Moment::SessionStarts(StartedBy::Compacted)
        && event.app == App::ClaudeCode
        && event.subagent.is_none()
        && !of_a_lane
        && !event.session.is_empty()
}

fn tell_the_facts<const WORDS: usize>(
    event: &Event,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Answer> {
    if lane::forgotten_on_request(hand.state_dir(), &event.session).is_some() {
        return Ok(Answer::Nothing);
    }
    let session = Session::new(event.app, &event.session);
    let Some(transcript) = transcript_of(&session)? else {
        return Ok(Answer::Nothing);
    };
    let (mut evidence, note) = Maker::by(hand).evidence_of(&transcript, &session)?;
    evidence
        .checks
        .retain(|run| run.verdict != Verdict::EndNotSeen);
    let gathered = Gathered::from(&evidence, note.as_ref());
    let factory = wf::executable()?.to_string_lossy().into_owned();
    let now = format!("--{NOW}");
    let command =
        lane::shell_join(&[&factory, SESSIONS, SHOW, &now, &session.id].map(str::to_owned));
    let facts = Facts::of(&evidence, &gathered, command);
    Ok(match facts.is_empty() {
        true => Answer::Nothing,
        false => Answer::ForAgent(facts.within(WORDS).to_string()),
    })
}

struct Item {
    place: usize,
    line: String,
}

struct Section {
    heading: &'static str,
    most_wanted_first: Vec<Item>,
    shown: usize,
}

struct Newest {
    text: String,
    is_whole: bool,
}

struct Facts {
    newest: Option<Newest>,
    sections: Vec<Section>,
    not_known: Vec<String>,
    command: String,
}

fn starts_of_words(text: &str) -> impl Iterator<Item = usize> {
    let mut letters = 0;
    text.char_indices().filter_map(move |(at, letter)| {
        if letter.is_whitespace() {
            letters = 0;
            return None;
        }
        letters += 1;
        (letters % LETTERS_COUNTED_AS_ONE_WORD == 1).then_some(at)
    })
}

fn words_in(text: &str) -> usize {
    starts_of_words(text).count()
}

fn shortened(text: &str, most: usize) -> String {
    match starts_of_words(text).nth(most) {
        None => text.to_owned(),
        Some(end) => {
            let more = words_in(text) - most;
            format!("{}… (+{more} more words)", text[..end].trim_end())
        }
    }
}

impl Section {
    fn new(heading: &'static str, lines: impl IntoIterator<Item = String>) -> Section {
        let items = lines.into_iter().enumerate();
        Section {
            heading,
            most_wanted_first: items.map(|(place, line)| Item { place, line }).collect(),
            shown: 0,
        }
    }

    fn of_earlier_messages(lines: impl IntoIterator<Item = String>) -> Section {
        let mut section = Section::new("Earlier messages, shortened", lines);
        section
            .most_wanted_first
            .sort_by_key(|item| (item.place != 0, std::cmp::Reverse(item.place)));
        section
    }
}

impl Facts {
    fn of(evidence: &Evidence, gathered: &Gathered, command: String) -> Facts {
        let text = &gathered.text;
        let (newest, earlier) = match evidence.typed.split_last() {
            Some((newest, earlier)) => (Some(newest), earlier),
            None => (None, evidence.typed.as_slice()),
        };
        let earlier = earlier
            .iter()
            .map(|typed| shortened(&text.on_one_line(&typed.text), WORDS_OF_AN_EARLIER_MESSAGE));
        let mut facts = Facts {
            newest: newest.map(|newest| Newest {
                text: text.on_its_lines(&newest.text),
                is_whole: true,
            }),
            sections: vec![Section::of_earlier_messages(earlier)],
            not_known: Vec::new(),
            command,
        };
        if evidence.unread_lines > 0 {
            facts.not_known.push(format!(
                "Lines of the transcript that could not be read: {}.",
                evidence.unread_lines
            ));
        }
        facts.add_the_work(evidence, gathered);
        facts
    }

    fn add_the_work(&mut self, evidence: &Evidence, gathered: &Gathered) {
        let uncommitted = gathered.uncommitted();
        let is_uncommitted = |file: &Path| {
            let all = uncommitted.as_deref().unwrap_or_default();
            all.iter().any(|uncommitted| file.starts_with(uncommitted))
        };
        let mut files: Vec<(bool, String)> = gathered
            .files()
            .map(|(path, file)| match is_uncommitted(path) {
                true => (true, format!("{file} (uncommitted)")),
                false => (false, file.to_string()),
            })
            .collect();
        files.sort_by_key(|(is_uncommitted, _)| !is_uncommitted);
        let commits: Vec<String> = gathered
            .commits_newest_first()
            .map(|commit| commit.to_string())
            .collect();
        if files.is_empty() && commits.is_empty() {
            return;
        }
        let not_known = [
            (
                uncommitted.is_none(),
                "Which files are uncommitted is not known.",
            ),
            (
                gathered.more_files_may_have_changed(evidence),
                "What its commands and subagents changed besides is not known.",
            ),
            (
                gathered.some_commits_unread(),
                "Whether it made more commits is not known.",
            ),
        ];
        let not_known = not_known.into_iter().filter(|(is_so, _)| *is_so);
        self.not_known
            .extend(not_known.map(|(_, what)| what.to_owned()));
        let files = files.into_iter().map(|(_, file)| file);
        let checks = gathered.checks.iter().map(ToString::to_string);
        self.sections.extend([
            Section::new("Changed files", files),
            Section::new("Commits", commits),
            Section::new("Checks", checks),
        ]);
    }

    fn is_empty(&self) -> bool {
        self.newest.is_none()
            && self
                .sections
                .iter()
                .all(|section| section.most_wanted_first.is_empty())
    }

    fn words(&self) -> usize {
        words_in(&self.to_string())
    }

    fn within(mut self, most: usize) -> Facts {
        self.cut_the_newest_if_it_does_not_fit(most);
        let mut has_room = vec![true; self.sections.len()];
        while has_room.contains(&true) {
            for (nth, has_room) in has_room.iter_mut().enumerate().filter(|(_, has)| **has) {
                let section = &mut self.sections[nth];
                if section.shown == section.most_wanted_first.len() {
                    *has_room = false;
                    continue;
                }
                section.shown += 1;
                if self.words() > most {
                    self.sections[nth].shown -= 1;
                    *has_room = false;
                }
            }
        }
        self
    }

    fn cut_the_newest_if_it_does_not_fit(&mut self, most: usize) {
        let all = self.words();
        if let Some(newest) = self.newest.as_mut().filter(|_| all > most) {
            let around = all - words_in(&newest.text);
            newest.text = shortened(&newest.text, most.saturating_sub(around) / 2);
            newest.is_whole = false;
        }
    }
}

impl fmt::Display for Section {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let all = self.most_wanted_first.len();
        write!(f, "{} ({all}", self.heading)?;
        if self.shown < all {
            write!(f, ", {} not shown", all - self.shown)?;
        }
        write!(f, ")")?;
        let mut shown: Vec<&Item> = self.most_wanted_first.iter().take(self.shown).collect();
        shown.sort_by_key(|item| item.place);
        shown
            .into_iter()
            .try_for_each(|item| write!(f, "\n- {}", item.line))
    }
}

impl fmt::Display for Facts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(INTRODUCTION)?;
        if let Some(Newest { text, is_whole }) = &self.newest {
            let how = match is_whole {
                true => "whole",
                false => "cut short",
            };
            write!(f, "\n\nThe person's newest message, {how}:\n{text}")?;
        }
        let has_some = |section: &&Section| !section.most_wanted_first.is_empty();
        for section in self.sections.iter().filter(has_some) {
            write!(f, "\n\n{section}")?;
        }
        if !self.not_known.is_empty() {
            write!(f, "\n\n{}", self.not_known.join("\n"))?;
        }
        write!(f, "\n\nThe whole recap: {}", self.command)
    }
}

#[cfg(test)]
mod tests {
    use super::{Facts, Newest, Section, shortened, words_in};

    fn facts(newest: &str, earlier: usize, files: usize) -> Facts {
        let message = |nth| format!("message {nth} {}", "fold ".repeat(20));
        Facts {
            newest: Some(Newest {
                text: newest.to_owned(),
                is_whole: true,
            }),
            sections: vec![
                Section::of_earlier_messages((0..earlier).map(message)),
                Section::new("Changed files", (0..files).map(|nth| format!("{nth}.rs"))),
            ],
            not_known: Vec::new(),
            command: String::from("show it"),
        }
    }

    #[test]
    fn the_first_and_the_latest_messages_are_shown_before_those_between_in_their_order() {
        let told = facts("staple it", 30, 3).within(120);
        assert!(told.words() <= 120, "{told}");
        let told = told.to_string();
        let at = |part: &str| {
            told.find(part)
                .unwrap_or_else(|| panic!("no {part}: {told}"))
        };
        assert!(at("- message 0 ") < at("- message 28 "), "{told}");
        assert!(at("- message 28 ") < at("- message 29 "), "{told}");
        assert!(!told.contains("- message 1 "), "{told}");
        assert!(
            told.contains(" not shown)") && told.contains("- 2.rs"),
            "{told}"
        );
    }

    #[test]
    fn a_newest_message_too_long_for_the_limit_leaves_room_for_the_facts() {
        for newest in ["fold ".repeat(900), "f".repeat(90_000)] {
            let told = facts(&newest, 2, 2).within(120);
            assert!(told.words() <= 120, "{told}");
            let told = told.to_string();
            assert!(told.contains("message, cut short:\nf"), "{told}");
            assert!(told.contains("more words)"), "{told}");
            assert!(
                told.contains("- message 0 ") && told.contains("- 0.rs"),
                "{told}"
            );
        }
    }

    #[test]
    fn a_long_run_of_letters_counts_as_several_words_and_is_cut_between_letters() {
        assert_eq!(words_in("fold the map"), 3);
        assert_eq!(words_in(&"é".repeat(49)), 3);
        let cut = shortened(&"é".repeat(49), 1);
        assert_eq!(cut, format!("{}… (+2 more words)", "é".repeat(24)));
    }
}
