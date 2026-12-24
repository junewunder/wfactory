use crate::quotes::Quote;

const SHELLS: [&str; 6] = ["bash", "sh", "zsh", "dash", "ksh", "fish"];
const COMMAND_FIELDS: [&str; 2] = ["command", "cmd"];
const LONGEST_COMMAND_READ_BACK: usize = 500;

pub(crate) fn holds_a_shell_command(before_the_quote: &str) -> bool {
    match json_field(before_the_quote) {
        Some(field) => is_a_command_field(field),
        None => is_after_a_shells_option(&words_of_the_last_command(before_the_quote)),
    }
}

pub(crate) fn is_a_command_field(name: &str) -> bool {
    COMMAND_FIELDS.contains(&name)
}

pub(crate) fn is_after_a_data_field(before_the_quote: &str) -> bool {
    json_field(before_the_quote).is_some_and(|field| !is_a_command_field(field))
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

fn is_short_options_ending_in(word: &str, last: char) -> bool {
    word.strip_prefix('-').is_some_and(|options| {
        options.ends_with(last) && options.bytes().all(|byte| byte.is_ascii_alphabetic())
    })
}

fn is_after_a_shells_option(words: &[&str]) -> bool {
    let shell = words
        .iter()
        .rposition(|word| SHELLS.contains(&word.rsplit('/').next().unwrap_or(word)));
    let Some((last, options)) = shell.and_then(|at| words[at + 1..].split_last()) else {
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
