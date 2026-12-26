use super::Language;

const QUOTES: [char; 3] = ['"', '\'', '`'];
const THREE: usize = 3;
const COMES_BEFORE_A_PATTERN: [&str; 7] =
    ["return", "typeof", "case", "in", "of", "await", "yield"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Word<'a> {
    pub text: &'a str,
    pub at: usize,
    pub column: usize,
    pub begins_a_line: bool,
}

impl Word<'_> {
    pub fn is_quoted(&self) -> bool {
        self.text.starts_with(QUOTES) && self.text.len() > 1
    }

    pub fn is_a_name(&self) -> bool {
        self.text.starts_with(is_of_a_name)
    }

    pub fn unquoted(&self) -> &str {
        self.text.trim_matches(QUOTES)
    }
}

fn is_of_a_name(letter: char) -> bool {
    letter.is_alphanumeric() || letter == '_' || letter == '$'
}

pub fn words(source: &str, language: Language) -> Vec<Word<'_>> {
    let mut words: Vec<Word<'_>> = Vec::new();
    let mut at = 0;
    let mut line_begins = 0;
    let mut begins_a_line = true;
    while let Some(letter) = source[at..].chars().next() {
        let rest = &source[at..];
        if letter.is_whitespace() {
            at += letter.len_utf8();
            if letter == '\n' {
                line_begins = at;
                begins_a_line = true;
            }
            continue;
        }
        let comment = comment_in(rest, language);
        if comment > 0 {
            at += comment;
            continue;
        }
        let is_a_pattern = language == Language::Script && begins_a_pattern(words.last(), rest);
        let length = if is_of_a_name(letter) {
            rest.find(|letter| !is_of_a_name(letter))
                .unwrap_or(rest.len())
        } else if QUOTES.contains(&letter) {
            quoted_in(rest, letter, language).unwrap_or(1)
        } else if is_a_pattern {
            pattern_in(rest).unwrap_or(1)
        } else {
            letter.len_utf8()
        };
        words.push(Word {
            text: &rest[..length],
            at,
            column: at - line_begins,
            begins_a_line,
        });
        begins_a_line = false;
        if let Some(last_line) = rest[..length].rfind('\n') {
            line_begins = at + last_line + 1;
        }
        at += length;
    }
    words
}

fn comment_in(rest: &str, language: Language) -> usize {
    let to_the_end_of_the_line = || rest.find('\n').unwrap_or(rest.len());
    if language == Language::Python {
        return if rest.starts_with('#') {
            to_the_end_of_the_line()
        } else {
            0
        };
    }
    if rest.starts_with("//") {
        return to_the_end_of_the_line();
    }
    match rest.strip_prefix("/*") {
        Some(inside) => inside.find("*/").map_or(rest.len(), |end| end + 4),
        None => 0,
    }
}

fn quoted_in(rest: &str, quote: char, language: Language) -> Option<usize> {
    let of_three: String = std::iter::repeat_n(quote, THREE).collect();
    let may_be_of_three = matches!(language, Language::Python | Language::Annotated);
    if may_be_of_three && rest.starts_with(&of_three) {
        let end = after_the_quote(rest, THREE, &of_three, true);
        return Some(end.unwrap_or(rest.len()));
    }
    let end = quote.to_string();
    if quote != '`' {
        return after_the_quote(rest, 1, &end, false);
    }
    match language {
        Language::Script => Some(after_the_template(rest)),
        _ => rest[1..].find('`').map(|end| end + 2),
    }
}

fn after_the_quote(rest: &str, from: usize, end: &str, spans_lines: bool) -> Option<usize> {
    let mut at = from;
    while let Some(letter) = rest[at..].chars().next() {
        if rest[at..].starts_with(end) {
            return Some(at + end.len());
        }
        if letter == '\n' && !spans_lines {
            return None;
        }
        at += letter.len_utf8();
        if letter == '\\' {
            at += rest[at..].chars().next().map_or(0, char::len_utf8);
        }
    }
    None
}

fn after_the_template(rest: &str) -> usize {
    let mut open: Vec<char> = Vec::new();
    let mut at = 0;
    while let Some(letter) = rest[at..].chars().next() {
        let in_text = open.last() == Some(&'`');
        match letter {
            '\\' => at += rest[at + 1..].chars().next().map_or(0, char::len_utf8),
            '`' if in_text => {
                open.pop();
            }
            '`' => open.push('`'),
            '$' if in_text && rest[at + 1..].starts_with('{') => {
                open.push('{');
                at += 1;
            }
            '{' if !in_text => open.push('{'),
            '}' if !in_text => {
                open.pop();
            }
            '"' | '\'' if !in_text => {
                let quoted = after_the_quote(&rest[at..], 1, &letter.to_string(), false);
                at += quoted.map_or(0, |length| length - 1);
            }
            _ => {}
        }
        at += letter.len_utf8();
        if open.is_empty() {
            return at;
        }
    }
    rest.len()
}

fn begins_a_pattern(before: Option<&Word<'_>>, rest: &str) -> bool {
    let after_a_value = |before: &Word<'_>| {
        before.is_quoted()
            || [")", "]", "}", "<"].contains(&before.text)
            || before.is_a_name() && !COMES_BEFORE_A_PATTERN.contains(&before.text)
    };
    rest.starts_with('/') && !rest.starts_with("/>") && !before.is_some_and(after_a_value)
}

fn pattern_in(rest: &str) -> Option<usize> {
    let mut in_a_class = false;
    let mut is_escaped = false;
    for (at, letter) in rest.char_indices().skip(1) {
        match letter {
            '\n' => return None,
            _ if is_escaped => is_escaped = false,
            '\\' => is_escaped = true,
            '[' => in_a_class = true,
            ']' => in_a_class = false,
            '/' if !in_a_class => return Some(at + 1),
            _ => {}
        }
    }
    None
}

pub fn text<'a>(words: &[Word<'a>], at: usize) -> &'a str {
    words.get(at).map_or("", |word| word.text)
}

pub fn place(words: &[Word<'_>], at: usize) -> usize {
    words.get(at).map_or(0, |word| word.at)
}

pub fn after_group(words: &[Word<'_>], opening: usize) -> usize {
    let mut depth = 0usize;
    for (at, word) in words.iter().enumerate().skip(opening) {
        match word.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            return at + 1;
        }
    }
    words.len()
}

pub fn joined(words: &[Word<'_>]) -> String {
    let texts: Vec<&str> = words.iter().map(|word| word.text).collect();
    texts.join(" ")
}

pub fn block(words: &[Word<'_>]) -> Option<String> {
    const WORDS_OF_AN_EMPTY_BLOCK: usize = 2;
    (words.len() > WORDS_OF_AN_EMPTY_BLOCK).then(|| joined(words))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brackets_in_strings_templates_patterns_and_comments_are_not_words_of_their_own() {
        for (language, source, wanted) in [
            (
                Language::Script,
                "a('}', `x ${f({b: `)`})} (`, /[/(]\\/{/) // }\n<p>don't</p> /* ) */ c / d",
                vec![
                    "a",
                    "(",
                    "'}'",
                    ",",
                    "`x ${f({b: `)`})} (`",
                    ",",
                    "/[/(]\\/{/",
                    ")",
                    "<",
                    "p",
                    ">",
                    "don",
                    "'",
                    "t",
                    "<",
                    "/",
                    "p",
                    ">",
                    "c",
                    "/",
                    "d",
                ],
            ),
            (
                Language::Python,
                "a = '''\n(\n''' # )\nb = \"\\\")\"",
                vec!["a", "=", "'''\n(\n'''", "b", "=", "\"\\\")\""],
            ),
            (
                Language::Go,
                "a(`\\`, '\"', \"}\")",
                vec!["a", "(", "`\\`", ",", "'\"'", ",", "\"}\"", ")"],
            ),
        ] {
            let read: Vec<&str> = words(source, language)
                .iter()
                .map(|word| word.text)
                .collect();
            assert_eq!(read, wanted, "{source}");
        }
    }
}
