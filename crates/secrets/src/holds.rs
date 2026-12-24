use crate::quotes::Quote;

const SHELLS: [&str; 6] = ["bash", "sh", "zsh", "dash", "ksh", "fish"];
const RUNS_ITS_ARGUMENT: [&str; 4] = ["eval", "watch", "--run", "--command"];
const COMMAND_FIELDS: [&str; 2] = ["command", "cmd"];
const TAKES_A_MESSAGE: [&str; 5] = ["--message", "--title", "--body", "--notes", "--subject"];
const SSH_OPTIONS_WITH_A_VALUE: &str = "BbcDEeFIiJLlmOopQRSWw";
const TMUX_RUNS_A_COMMAND: [&str; 10] = [
    "new-session",
    "new",
    "new-window",
    "neww",
    "split-window",
    "splitw",
    "respawn-pane",
    "respawn-window",
    "send-keys",
    "send",
];
const LONGEST_COMMAND_READ_BACK: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds {
    OneAssignment,
    Command,
    Message,
}

impl Holds {
    pub fn of_the_quote_after(before: &str) -> Holds {
        if let Some(field) = json_field(before) {
            return if COMMAND_FIELDS.contains(&field) {
                Holds::Command
            } else {
                Holds::Message
            };
        }
        let words = words_of_the_last_command(before);
        if runs_the_next_word(&words) {
            Holds::Command
        } else if words.last().is_some_and(|word| takes_a_message(word)) {
            Holds::Message
        } else {
            Holds::OneAssignment
        }
    }
}

fn json_field(before: &str) -> Option<&str> {
    before
        .trim_end()
        .strip_suffix(':')?
        .trim_end()
        .strip_suffix(['"', '\''])?
        .trim_end_matches('\\')
        .rsplit(|char: char| !char.is_alphanumeric() && !matches!(char, '_' | '-'))
        .next()
}

fn words_of_the_last_command(before: &str) -> Vec<&str> {
    let start = before
        .char_indices()
        .rev()
        .take(LONGEST_COMMAND_READ_BACK)
        .take_while(|(_, char)| !matches!(char, ';' | '&' | '|' | '\n' | '(' | '`'))
        .last()
        .map_or(before.len(), |(at, _)| at);
    before[start..]
        .split(|char: char| {
            char.is_whitespace() || Quote::is_a_mark(char) || matches!(char, '\\' | ',' | '[' | ']')
        })
        .map(|word| word.trim_end_matches('='))
        .filter(|word| !word.is_empty())
        .collect()
}

fn runs_the_next_word(words: &[&str]) -> bool {
    words
        .last()
        .is_some_and(|word| RUNS_ITS_ARGUMENT.contains(word))
        || is_after_a_shells_option(words)
        || is_after_an_ssh_host(words)
        || is_for_a_tmux_window(words)
}

fn after_the_program<'w, 't>(words: &'w [&'t str], programs: &[&str]) -> Option<&'w [&'t str]> {
    let at = words.iter().rposition(|word| {
        let name = word.rsplit('/').next().unwrap_or(word);
        programs.contains(&name)
    })?;
    Some(&words[at + 1..])
}

fn is_short_options_ending_in(word: &str, last: char) -> bool {
    word.strip_prefix('-').is_some_and(|options| {
        options.ends_with(last) && options.bytes().all(|byte| byte.is_ascii_alphabetic())
    })
}

fn is_after_a_shells_option(words: &[&str]) -> bool {
    let Some((last, options)) =
        after_the_program(words, &SHELLS).and_then(|options| options.split_last())
    else {
        return false;
    };
    let mut names_a_setting = false;
    is_short_options_ending_in(last, 'c')
        && options.iter().all(|word| {
            let is_expected = names_a_setting || word.starts_with(['-', '+']);
            names_a_setting = !names_a_setting && is_short_options_ending_in(word, 'o');
            is_expected
        })
}

fn is_after_an_ssh_host(words: &[&str]) -> bool {
    let Some(arguments) = after_the_program(words, &["ssh"]) else {
        return false;
    };
    let mut arguments = arguments.iter();
    let mut hosts = 0;
    while let Some(word) = arguments.next() {
        let Some(options) = word.strip_prefix('-') else {
            hosts += 1;
            continue;
        };
        let takes_a_value = options.find(|option| SSH_OPTIONS_WITH_A_VALUE.contains(option));
        let is_in_the_next_word = takes_a_value.is_some_and(|at| at + 1 == options.len());
        if is_in_the_next_word && arguments.next().is_none() {
            return false;
        }
    }
    hosts == 1
}

fn is_for_a_tmux_window(words: &[&str]) -> bool {
    after_the_program(words, &["tmux"]).is_some_and(|arguments| {
        arguments.last() != Some(&"-e")
            && arguments
                .iter()
                .any(|word| TMUX_RUNS_A_COMMAND.contains(word))
    })
}

fn takes_a_message(word: &str) -> bool {
    TAKES_A_MESSAGE.contains(&word) || is_short_options_ending_in(word, 'm')
}
