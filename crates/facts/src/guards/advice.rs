use std::path::Path;

use wf::hook::Call;
use wf::report::BASH_TOOL;
use wf::report::shell::git::is_read_only;

use super::effect::{Act, Refused, ran_by, subcommand_of};
use crate::past::PastCall;

const CODE: &str = "`";
const COMES_BEFORE_A_PROGRAM: [&str; 3] = [CODE, "run", "use"];
const WITHOUT: &str = "without";
const TOOL: &str = "tool";
const GIT: &str = "git";
const TOOLS_NAMED_BY_A_PLAIN_WORD: [&str; 6] = ["Agent", "Edit", "Read", "Skill", "Task", "Write"];

pub(super) struct Advice {
    words: Vec<String>,
}

pub(super) fn words_of(text: &str) -> Vec<String> {
    let is_of_a_word = |letter: char| letter.is_alphanumeric() || "-_/.=@+~{}:$".contains(letter);
    let mut words = Vec::new();
    let mut word = String::new();
    for letter in text.chars().chain([' ']) {
        if is_of_a_word(letter) {
            word.push(letter);
            continue;
        }
        let whole = word.trim_end_matches(['.', ':']);
        if !whole.is_empty() {
            words.push(whole.to_owned());
        }
        word.clear();
        if letter == '`' {
            words.push(CODE.to_owned());
        }
    }
    words
}

impl Advice {
    pub fn of(text: &str) -> Advice {
        Advice {
            words: words_of(text),
        }
    }

    pub fn how_often_it_names(&self, words: &[String]) -> usize {
        words
            .iter()
            .filter(|word| self.words.contains(word))
            .count()
    }

    fn has(&self, wanted: &str) -> bool {
        self.words
            .iter()
            .any(|word| word.eq_ignore_ascii_case(wanted))
    }

    fn has_side_by_side(&self, first: &str, second: &str) -> bool {
        self.words.windows(2).any(|two| {
            matches!(two, [one, other]
                if one.eq_ignore_ascii_case(first) && other.eq_ignore_ascii_case(second))
        })
    }

    fn names_the_tool(&self, call: &Call) -> bool {
        let tool = call.tool.as_str();
        if tool == BASH_TOOL {
            return false;
        }
        if TOOLS_NAMED_BY_A_PLAIN_WORD.contains(&tool) {
            return self.has_side_by_side(tool, TOOL);
        }
        let short = tool.rsplit("__").next().unwrap_or(tool);
        self.words.iter().any(|word| word == tool || word == short)
    }

    fn names_a_setting(&self, call: &Call, refused: &Call) -> bool {
        let settings = call.input.as_object().into_iter().flatten();
        settings
            .filter(|(name, value)| name.contains('_') && **value != false)
            .any(|(name, value)| self.words.contains(name) && refused.input[name] != *value)
    }

    fn names_the_program(&self, act: &Act) -> bool {
        let program = act.program.as_str();
        let subcommand = subcommand_of(program, &act.args);
        if let Some(subcommand) = subcommand {
            let does_something = program == GIT && !is_read_only(&act.args);
            return self.has_side_by_side(program, subcommand)
                || (does_something && self.has(subcommand));
        }
        if act.changes_nothing() {
            return false;
        }
        let is_led_to = |before: &str| {
            COMES_BEFORE_A_PROGRAM
                .iter()
                .any(|word| before.eq_ignore_ascii_case(word))
        };
        let is_given_what_it_takes = |after: &str| {
            let is_a_placeholder = after.len() > 1 && after.chars().all(|c| c.is_ascii_uppercase());
            is_a_placeholder || after.starts_with('-') || act.args.iter().any(|arg| arg == after)
        };
        self.words.windows(2).any(|two| {
            matches!(two, [one, other]
                if (other == program && is_led_to(one))
                    || (one == program && is_given_what_it_takes(other)))
        })
    }

    fn names_its_first_words(&self, act: &Act) -> bool {
        matches!(act.args.as_slice(), [first, second, ..]
            if !first.starts_with('-') && self.has_side_by_side(first, second))
    }

    fn names_a_flag_of(&self, act: &Act, refused: &Refused) -> bool {
        refused.has_the_program(&act.program)
            && act.args.iter().any(|arg| {
                let flag = arg.split('=').next().unwrap_or(arg);
                flag.len() > 2
                    && flag.starts_with("--")
                    && self
                        .words
                        .iter()
                        .any(|word| word.split('=').next() == Some(flag))
                    && !refused.has_the_word(flag)
            })
    }

    fn names_the_file(&self, file: &Path, folder: &Path) -> bool {
        let whole = folder.join(file);
        let inside = whole.strip_prefix(folder).unwrap_or(&whole);
        self.words
            .iter()
            .any(|word| Path::new(word) == whole || Path::new(word) == inside)
    }

    pub fn is_followed_by(&self, call: &PastCall, refused: &Refused) -> bool {
        call.asked().is_some_and(|(event, asked)| {
            self.names_the_tool(asked)
                || self.names_a_setting(asked, &refused.call)
                || event.app.edited_files(asked).into_iter().any(|file| {
                    !refused.has_the_file(&event.folder.join(file))
                        && self.names_the_file(file, &event.folder)
                })
                || ran_by(event).iter().map(Act::of).any(|act| {
                    self.names_the_program(&act)
                        || self.names_its_first_words(&act)
                        || self.names_a_flag_of(&act, refused)
                        || (self.has(WITHOUT) && refused.is_done_without_what_was_stopped(&act))
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_of_an_advice_leave_out_its_punctuation() {
        assert_eq!(
            words_of("Instead, call start_job (mcp__wf__start_job), or run: `git add -- a.rs`."),
            [
                "Instead",
                "call",
                "start_job",
                "mcp__wf__start_job",
                "or",
                "run",
                "`",
                "git",
                "add",
                "--",
                "a.rs",
                "`"
            ]
        );
    }
}
