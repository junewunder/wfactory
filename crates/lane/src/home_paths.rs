use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

const PATH_START: &str = r"(?:^|[^\w./~-]|://|(?:^|[^\w./~-])-[A-Za-z])";

static HOME: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(&format!(
        r"{PATH_START}(?:/var)?(?:/home|/Users|(?i:[a-z]:[\\/]+Users))[\\/]+([\w.-]*\w)"
    ))
    .ok()
});

static ROOT_OR_PROJECT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?:{PATH_START}(?:/var)?/root[\\/]+|\bprojects/-(?:var-)?(?:home|Users)-)[\w.-]*\w"
    ))
    .ok()
});

pub fn holds_home_path_in_question(text: &str, home: Option<&str>) -> bool {
    holds_home_path(text, home, |_| true)
        || ROOT_OR_PROJECT.iter().any(|pattern| pattern.is_match(text))
}

pub fn holds_home_path(text: &str, home: Option<&str>, counts: impl Fn(&str) -> bool) -> bool {
    let named = HOME
        .iter()
        .any(|pattern| pattern.captures_iter(text).any(|found| counts(&found[1])));
    named
        || home
            .map(|home| home.trim_end_matches('/'))
            .filter(|home| !home.is_empty())
            .is_some_and(|home| {
                holds(text, home, may_come_before_a_path)
                    || holds(
                        text,
                        &crate::project_dir_name(Path::new(home)),
                        may_come_before_a_folder_name,
                    )
            })
}

fn holds(text: &str, word: &str, may_come_before: impl Fn(&str) -> bool) -> bool {
    text.match_indices(word).any(|(at, _)| {
        may_come_before(&text[..at]) && !text[at + word.len()..].starts_with(char::is_alphanumeric)
    })
}

fn may_come_before_a_path(before: &str) -> bool {
    !before.ends_with(char::is_alphanumeric) || ends_with_a_flag_of_one_letter(before)
}

fn ends_with_a_flag_of_one_letter(text: &str) -> bool {
    text.strip_suffix(|letter: char| letter.is_ascii_alphabetic())
        .and_then(|text| text.strip_suffix('-'))
        .is_some_and(|before| {
            !before.ends_with(|it: char| it.is_alphanumeric() || "_./~-".contains(it))
        })
}

fn may_come_before_a_folder_name(before: &str) -> bool {
    before.is_empty()
        || before.ends_with(|it: char| it.is_whitespace() || matches!(it, '/' | '"' | '\'' | '`'))
}
