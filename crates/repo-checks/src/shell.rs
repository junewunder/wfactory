mod failure;

use std::iter::Peekable;

use self::failure::{Command, Lead, Role, Status};
use crate::paths;

const FOLDER_OF_THE_RECIPE: &str = "${CURDIR}";
const CUT_OFF_SUBSTITUTION: &str = "$()";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub words: Vec<String>,
    pub quoted_substitutions: Vec<String>,
    pub directory: Option<String>,
    pub fails_the_text: bool,
    pub asserts: bool,
    pub fails_when_it_passes: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Joint {
    Next,
    And,
    Or,
    Pipe,
    Loses,
}

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Word(String),
    Substitution(String),
    Ends(Joint),
    Opens,
    Closes,
}

fn parts(text: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = text.chars().peekable();
    let mut before = None;
    let mut may_be_cut_off = Vec::new();
    let mut backquote_may_be_cut_off = None;
    while let Some(c) = chars.next() {
        let is_absolute = word.as_ref().is_some_and(|word| word.starts_with('/'));
        let mut is_cut_off = false;
        let mut ends = None;
        match c {
            '\\' => match chars.next() {
                None | Some('\n') => {}
                Some(escaped) => word.get_or_insert_default().push(escaped),
            },
            '\'' => word
                .get_or_insert_default()
                .extend(chars.by_ref().take_while(|c| *c != '\'')),
            '"' => {
                let word = word.get_or_insert_default();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '$' if chars.next_if_eq(&'(').is_some() => {
                            let inner = until_closed(&mut chars);
                            word.push_str("$(");
                            word.push_str(&inner);
                            word.push(')');
                            if !inner.starts_with('(') {
                                parts.push(Part::Substitution(inner));
                            }
                        }
                        '`' => {
                            if let Some(inner) = backquoted(&mut chars, word) {
                                parts.push(Part::Substitution(inner));
                            }
                        }
                        '\\' => match chars.next() {
                            Some(escaped @ ('"' | '\\' | '$' | '`')) => word.push(escaped),
                            Some('\n') | None => {}
                            Some(other) => word.extend(['\\', other]),
                        },
                        c => word.push(c),
                    }
                }
            }
            '#' if word.is_none() => while chars.next_if(|c| *c != '\n').is_some() {},
            '&' if before == Some('>') || chars.peek() == Some(&'>') => {
                word.get_or_insert_default().push(c);
            }
            '&' if chars.next_if_eq(&'&').is_some() => ends = Some(Part::Ends(Joint::And)),
            '|' if chars.next_if_eq(&'|').is_some() => ends = Some(Part::Ends(Joint::Or)),
            '|' => ends = Some(Part::Ends(Joint::Pipe)),
            '&' => ends = Some(Part::Ends(Joint::Loses)),
            '`' => {
                match backquote_may_be_cut_off.take() {
                    Some(may_be) => is_cut_off = may_be,
                    None => backquote_may_be_cut_off = Some(!is_absolute),
                }
                ends = Some(Part::Ends(Joint::Loses));
            }
            ';' | '\n' => ends = Some(Part::Ends(Joint::Next)),
            '(' => {
                may_be_cut_off.push(before == Some('$') && !is_absolute);
                ends = Some(Part::Opens);
            }
            ')' => {
                is_cut_off = may_be_cut_off.pop() == Some(true);
                ends = Some(Part::Closes);
            }
            c if c.is_whitespace() => parts.extend(word.take().map(Part::Word)),
            c => word.get_or_insert_default().push(c),
        }
        if let Some(end) = ends {
            parts.extend(word.take().map(Part::Word));
            parts.push(end);
        }
        if is_cut_off && chars.peek() == Some(&'/') {
            word = Some(CUT_OFF_SUBSTITUTION.to_owned());
        }
        before = Some(c);
    }
    parts.extend(word.map(Part::Word));
    parts.push(Part::Ends(Joint::Next));
    parts
}

#[derive(Default)]
struct Standing {
    compounds: usize,
    substitutions: Vec<bool>,
    follows_a_substitution: bool,
    exits_on_error: bool,
    goes_no_further: bool,
    is_in_a_condition: bool,
    parentheses_opened: usize,
    awaits_the_body_of_a_function: bool,
}

impl Standing {
    fn is_plain(&self) -> bool {
        self.compounds == 0
            && !self.goes_no_further
            && !self.follows_a_substitution
            && !self.substitutions.contains(&true)
    }

    fn takes(
        &mut self,
        words: Vec<String>,
        quoted_substitutions: Vec<String>,
        before: Option<Joint>,
    ) -> Command {
        let was_plain_before = self.is_plain();
        let (mut lead, rest) = Lead::of(&words);
        let role = Role::of(rest);
        if std::mem::take(&mut self.awaits_the_body_of_a_function) {
            lead.is_the_body_of_a_function();
        }
        self.compounds += lead.opens;
        lead.opens += std::mem::take(&mut self.parentheses_opened);
        self.is_in_a_condition =
            lead.head.is_some() || (self.is_in_a_condition && !lead.starts_a_branch);
        let depth = self.compounds + self.substitutions.len();
        let is_plain = self.is_plain() && !lead.is_negated;
        if role == Role::Closes {
            self.compounds = self.compounds.saturating_sub(1);
        }
        let always_runs = is_plain && !matches!(before, Some(Joint::And | Joint::Or));
        if let [set, options @ ..] = rest
            && set == "set"
        {
            let starts_a_subshell = is_plain && lead.opens > 0;
            self.sets(options, always_runs || starts_a_subshell);
        }
        let reads_a_text = words
            .iter()
            .any(|word| word.starts_with("<<") && !word.starts_with("<<<"));
        let may_end_the_text_without_failing =
            reads_a_text || role.may_leave_without_failing(before);
        self.goes_no_further |=
            may_end_the_text_without_failing || (always_runs && matches!(role, Role::Leaves(_)));
        Command {
            role,
            lead,
            is_plain,
            was_plain_before,
            is_in_a_condition: self.is_in_a_condition,
            may_end_the_text_without_failing,
            depth,
            parentheses: self.substitutions.len(),
            joint: Joint::Next,
            ran: Some(Ran {
                words,
                quoted_substitutions,
                directory: None,
                fails_the_text: false,
                asserts: false,
                fails_when_it_passes: false,
            }),
        }
    }

    fn sets(&mut self, options: &[String], always_runs: bool) {
        for option in options {
            if option == "errexit" || (is_short(option, '-') && option.contains('e')) {
                self.exits_on_error |= always_runs;
            } else if is_short(option, '+') && option.contains('e') {
                self.exits_on_error = false;
            }
        }
    }
}

fn is_short(option: &str, sign: char) -> bool {
    option
        .strip_prefix(sign)
        .is_some_and(|letters| !letters.starts_with(sign))
}

pub fn commands(text: &str, directory: Option<&str>) -> Vec<Ran> {
    let mut commands: Vec<Command> = Vec::new();
    let mut shell: Vec<Status> = Vec::new();
    let mut shells = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut quoted_substitutions = Vec::new();
    let text = match directory {
        Some(folder) => text.replace(FOLDER_OF_THE_RECIPE, &paths::from_the_top(folder)),
        None => text.to_owned(),
    };
    let mut directory = directory.map(str::to_owned);
    let mut around = Vec::new();
    let mut standing = Standing::default();
    let mut just_closed = false;
    let mut just_opened_after_a_name = false;
    for part in parts(&text) {
        if let Part::Word(word) = part {
            words.push(word);
            continue;
        }
        if let Part::Substitution(text) = part {
            quoted_substitutions.push(text);
            continue;
        }
        let words = std::mem::take(&mut words);
        let is_a_substitution = words.last().is_some_and(|word| word.ends_with('$'));
        let opens_after_a_name =
            part == Part::Opens && words.last().is_some_and(|word| !word.ends_with(['$', '=']));
        let defines_a_function =
            just_opened_after_a_name && part == Part::Closes && words.is_empty();
        just_opened_after_a_name = opens_after_a_name;
        let joint = match part {
            Part::Ends(joint) => joint,
            Part::Opens if !words.is_empty() => Joint::Loses,
            _ => Joint::Next,
        };
        if words.is_empty() {
            if let Some(last) = shell.last_mut().filter(|_| just_closed) {
                last.joint = joint;
                commands[last.at].joint = joint;
            }
        } else {
            let moves_to = match words.as_slice() {
                [cd, to, ..] if cd == "cd" => Some(to.clone()),
                _ => None,
            };
            let mut command = standing.takes(
                words,
                std::mem::take(&mut quoted_substitutions),
                commands.last().map(|last| last.joint),
            );
            command.joint = joint;
            if let Some(ran) = &mut command.ran {
                ran.directory.clone_from(&directory);
            }
            if let Some(to) = moves_to {
                directory = directory.and_then(|from| paths::joined(&from, &to));
                command.ran = command
                    .ran
                    .filter(|ran| !ran.quoted_substitutions.is_empty());
            }
            shell.push(Status {
                at: commands.len(),
                exits_on_error: standing.exits_on_error,
                joint,
            });
            commands.push(command);
        }
        just_closed = part == Part::Closes;
        match part {
            Part::Opens => {
                around.push((
                    directory.clone(),
                    standing.exits_on_error,
                    std::mem::take(&mut shell),
                ));
                standing.parentheses_opened += 1;
                let is_a_body = std::mem::take(&mut standing.awaits_the_body_of_a_function);
                standing.substitutions.push(is_a_substitution || is_a_body);
            }
            Part::Closes => {
                standing.parentheses_opened = standing.parentheses_opened.saturating_sub(1);
                if let Some((outer, exits_on_error, mut parent)) = around.pop() {
                    directory = outer;
                    standing.exits_on_error = exits_on_error;
                    if let Some(last) = shell.last() {
                        parent.push(Status {
                            at: last.at,
                            exits_on_error,
                            joint: Joint::Next,
                        });
                        shells.push(shell);
                    }
                    shell = parent;
                }
                standing.follows_a_substitution = standing.substitutions.pop() == Some(true);
                standing.awaits_the_body_of_a_function = defines_a_function;
            }
            Part::Ends(_) => standing.follows_a_substitution = false,
            Part::Word(_) | Part::Substitution(_) => {}
        }
    }
    shells.push(shell);
    failure::told(commands, shells)
}

pub fn exiting_on_error(text: &str, does_so: bool) -> String {
    let first = if does_so { "set -e\n" } else { "" };
    format!("{first}{text}")
}

pub fn substituted(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let (mut is_in_single, mut is_in_double) = (false, false);
    let mut backtick = None;
    let mut before = '\n';
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        let after = &text[at + c.len_utf8()..];
        match c {
            '\'' if !is_in_double => is_in_single = !is_in_single,
            _ if is_in_single => {}
            '\\' => {
                chars.next();
            }
            '"' => is_in_double = !is_in_double,
            '#' if !is_in_double && before.is_whitespace() => {
                chars.by_ref().find(|(_, c)| *c == '\n');
            }
            '$' if after.starts_with('(') => {
                found.push(until_closed(&mut after[1..].chars().peekable()));
            }
            '`' => match backtick.take() {
                Some(from) => found.push(text[from..at].to_owned()),
                None => backtick = Some(at + 1),
            },
            _ => {}
        }
        before = c;
    }
    found
}

fn backquoted(chars: &mut impl Iterator<Item = char>, word: &mut String) -> Option<String> {
    word.push('`');
    let mut inner = String::new();
    while let Some(c) = chars.next() {
        word.push(c);
        match c {
            '`' => return Some(inner),
            '\\' => {
                let escaped = chars.next()?;
                word.push(escaped);
                if !matches!(escaped, '$' | '`' | '\\') {
                    inner.push('\\');
                }
                inner.push(escaped);
            }
            _ => inner.push(c),
        }
    }
    None
}

fn here_document(
    chars: &mut Peekable<impl Iterator<Item = char>>,
    text: &mut String,
) -> Option<(String, bool)> {
    text.push_str("<<");
    if chars.next_if_eq(&'<').is_some() {
        text.push('<');
        return None;
    }
    let strip_tabs = chars.next_if_eq(&'-').is_some();
    if strip_tabs {
        text.push('-');
    }
    while let Some(space) = chars.next_if(|c| matches!(c, ' ' | '\t')) {
        text.push(space);
    }
    let mut delimiter = String::new();
    let mut quote = None;
    let start = text.len();
    while let Some(c) = chars.next_if(|c| quote.is_some() || !separates_words(*c)) {
        text.push(c);
        match c {
            _ if quote == Some(c) => quote = None,
            '\'' | '"' if quote.is_none() => quote = Some(c),
            '\\' if quote != Some('\'') => {
                let escaped = chars.next()?;
                text.push(escaped);
                delimiter.push(escaped);
            }
            _ => delimiter.push(c),
        }
    }
    (text.len() > start).then_some((delimiter, strip_tabs))
}

fn separates_words(c: char) -> bool {
    c.is_whitespace() || matches!(c, '(' | ')' | ';' | '&' | '|' | '<' | '>')
}

fn through_delimiter(
    chars: &mut Peekable<impl Iterator<Item = char> + Clone>,
    text: &mut String,
    delimiter: &str,
    strip_tabs: bool,
) {
    let mut start = text.len();
    let mut first_close = None;
    while let Some(&c) = chars.peek() {
        if matches!(c, '\n' | ')') && &text[start..] == delimiter {
            if chars.next_if_eq(&'\n').is_some() {
                text.push('\n');
            }
            return;
        }
        if c == ')' {
            first_close.get_or_insert_with(|| (chars.clone(), text.len()));
        }
        if c == '\n' || (strip_tabs && c == '\t' && start == text.len()) {
            start = text.len() + 1;
        }
        chars.next();
        text.push(c);
    }
    if let Some((close, end)) = first_close {
        *chars = close;
        text.truncate(end);
    }
}

fn until_closed(chars: &mut Peekable<impl Iterator<Item = char> + Clone>) -> String {
    let mut text = String::new();
    let mut outer = Vec::new();
    let mut quote = None;
    let mut starts_word = true;
    let mut documents = Vec::new();
    while let Some(c) = chars.next() {
        match c {
            _ if quote == Some(c) => quote = None,
            _ if quote == Some('\'') => {}
            '\\' => {
                text.push(c);
                if let Some(escaped) = chars.next() {
                    text.push(escaped);
                    starts_word &= escaped == '\n';
                }
                continue;
            }
            '`' => {
                backquoted(chars, &mut text);
                starts_word = false;
                continue;
            }
            '(' if quote.is_none() || text.ends_with('$') => {
                outer.push((quote.take(), std::mem::take(&mut documents)));
            }
            _ if quote.is_some() => {}
            '"' | '\'' => quote = Some(c),
            '#' if starts_word => {
                text.push(c);
                while let Some(c) = chars.next_if(|c| *c != '\n') {
                    text.push(c);
                }
                continue;
            }
            '<' if chars.next_if_eq(&'<').is_some() => {
                documents.extend(here_document(chars, &mut text));
                starts_word = false;
                continue;
            }
            '\n' => {
                text.push(c);
                for (delimiter, strip_tabs) in documents.drain(..) {
                    through_delimiter(chars, &mut text, &delimiter, strip_tabs);
                }
                starts_word = true;
                continue;
            }
            ')' => match outer.pop() {
                Some(parent) => (quote, documents) = parent,
                None => break,
            },
            _ => {}
        }
        starts_word = quote.is_none() && separates_words(c);
        text.push(c);
    }
    text
}

pub fn subshells_as_groups(text: &str) -> String {
    let mut groups = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let before = groups.chars().next_back();
        let is_read_whole = matches!(before, Some('$' | '='));
        let stands_alone = before.is_none_or(|c| c.is_whitespace() || ";&|({".contains(c));
        let within = (c == '(' && (is_read_whole || stands_alone))
            .then(|| closed_at(&rest[1..]))
            .flatten()
            .map(|at| rest[1..].split_at(at));
        if let Some((within, after)) = within {
            let after = &after[1..];
            let goes_on = after.trim_start_matches([' ', '\t']);
            let is_redirected = goes_on
                .trim_start_matches(|c: char| c.is_ascii_digit() || c == '&')
                .starts_with(['>', '|']);
            if is_read_whole {
                rest = after;
                continue;
            } else if is_redirected && !within.trim().is_empty() {
                groups.extend(["\n{\n", &subshells_as_groups(within), "\n}"]);
                rest = after;
                continue;
            }
        }
        let (taken, after) = rest.split_at(piece(rest, before));
        groups.push_str(taken);
        rest = after;
    }
    groups
}

fn piece(text: &str, before: Option<char>) -> usize {
    let mut chars = text.char_indices();
    let Some((_, first)) = chars.next() else {
        return 0;
    };
    let last = match first {
        '\\' => chars.next(),
        '\'' => chars.find(|(_, c)| *c == '\''),
        '"' => loop {
            match chars.next() {
                Some((_, '\\')) => {
                    chars.next();
                }
                Some((_, c)) if c != '"' => {}
                end => break end,
            }
        },
        '#' if before.is_none_or(|c| c.is_whitespace() || ";&|()".contains(c)) => {
            return text.find('\n').unwrap_or(text.len());
        }
        c => Some((0, c)),
    };
    last.map_or(text.len(), |(at, c)| at + c.len_utf8())
}

fn closed_at(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut at = 0;
    let mut before = None;
    while let Some(c) = text[at..].chars().next() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(at),
            ')' => depth -= 1,
            _ => {}
        }
        at += piece(&text[at..], before);
        before = text[..at].chars().next_back();
    }
    None
}

pub fn quoted(word: &str) -> String {
    let is_plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_alphanumeric() || "_@%+=:,./-".contains(c));
    if is_plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::{commands, substituted};

    #[test]
    fn a_text_within_quotes_that_the_shell_runs_is_found_and_one_it_only_prints_is_not() {
        let table: [(&str, &[&str]); 6] = [
            ("test -z \"$(gofmt -l .)\"", &["gofmt -l ."]),
            ("out=\"`gofmt -l .`\"", &["gofmt -l ."]),
            ("a \"$(b $(c) d)\"", &["b $(c) d", "c"]),
            ("echo 'run `black .`' '$(a)'", &[]),
            ("a # don't $(b)\nc \"$(d)\"", &["d"]),
            ("a \\$(b)", &[]),
        ];
        for (text, expected) in table {
            assert_eq!(substituted(text), expected, "{text}");
        }
    }

    #[test]
    fn only_shell_syntax_can_close_a_substitution() {
        for inner in [
            "\n# don't cache )\nnpm run gen\n",
            "echo done;# don't cache\nnpm run gen",
            "cat <<EOF\nDon't edit\nEOF\n",
            "cat <<EOF\nhello\nEOF",
            "cat <<- 'END'\n\tDon't edit )\n\tEND",
            "cat <<EOF\nEOFextra)\n\tEOF)\nEOF",
            "echo \"$(cat <<EOF\nhello\nEOF)\" done",
            "cat <<EOF\nhello\n",
            "cat <<- 'END' # read input\n\t)\n\tEND\n",
            "cat <<ONE <<\"TWO\"\n)\nONE\n'\nTWO\n",
            "cat <<EOF $(echo name\n)\nDon't edit\nEOF\n",
            "echo $((1 << 2))\necho done",
            "echo a#b",
            "echo \"#\"",
            "cat <<< text",
        ] {
            let text = format!("out=\"$({inner})\"\nnpm run lint");
            assert_eq!(substituted(&text)[0], inner, "preserve the body in {text}");
            let ran = commands(&text, Some(""));
            assert_eq!(ran.len(), 2, "keep lint separate in {text}");
            assert_eq!(ran[0].quoted_substitutions, [inner], "{text}");
            assert_eq!(ran[1].words, ["npm", "run", "lint"], "{text}");
        }
    }

    #[test]
    fn a_line_is_split_into_the_commands_it_runs_and_where() {
        let table: [(&str, &[(&str, &str)]); 7] = [
            (
                "a && b || c; d | e",
                &[("a", ""), ("b", ""), ("c", ""), ("d", ""), ("e", "")],
            ),
            ("echo \"git push && x\"", &[("echo|git push && x", "")]),
            ("(cd web && lint) && test", &[("lint", "web"), ("test", "")]),
            ("cd web && lint", &[("lint", "web")]),
            ("lint 2>&1 &> out", &[("lint|2>&1|&>|out", "")]),
            ("lint # push\ntest", &[("lint", ""), ("test", "")]),
            (
                "x=$(git push) y",
                &[("x=$", ""), ("git|push", ""), ("y", "")],
            ),
        ];
        for (text, expected) in table {
            let ran: Vec<(String, String)> = commands(text, Some(""))
                .into_iter()
                .map(|ran| (ran.words.join("|"), ran.directory.unwrap()))
                .collect();
            let expected: Vec<(String, String)> = expected
                .iter()
                .map(|(words, at)| (String::from(*words), String::from(*at)))
                .collect();
            assert_eq!(ran, expected, "{text}");
        }
        assert_eq!(commands("cd /tmp && lint", Some(""))[0].directory, None);
    }

    #[test]
    fn a_command_whose_failure_the_text_may_lose_is_told_from_one_whose_failure_it_keeps() {
        for text in [
            "lint",
            "a && lint",
            "lint && a",
            "a; lint",
            "a | lint",
            "(cd web && lint) && a",
            "cd web\nlint",
            "set -e\nlint\na",
            "set -euo pipefail; lint; a",
            "set -o errexit\nlint\na",
            "if a; then b; fi\nlint",
            "lint && cd web",
            "cd web || exit 1\nlint",
            "if [ -z \"$CI\" ]; then exit 1; fi\nlint",
            "[ -n \"$CI\" ] && lint",
            "lint || exit 1\na",
            "lint || { echo bad; exit 1; }\na",
            "if ! lint; then echo bad; exit 1; fi\na",
            "if lint; then a; else exit 1; fi\na",
            "lint || { [ -z \"$CI\" ] && echo here; exit 1; }",
            "check() { a || exit 1; }\nlint || exit 1\nb",
            "check() (a)\nlint",
            "all=()\nlint",
        ] {
            assert!(keeps_the_failure(text), "{text}");
        }
        for text in [
            "lint || true",
            "a || lint",
            "lint; a",
            "lint\na",
            "lint | tee out",
            "lint &",
            "! lint",
            "if a; then lint; fi",
            "set -e\nif lint; then a; fi",
            "set -e\nlint && a\nb",
            "set -e\nset +e\nlint\na",
            "for one in a b; do lint; done",
            "said=$(lint)",
            "exit 0\nlint",
            "cat <<END\nlint\nEND",
            "check() {\n  lint\n}",
            "[ -n \"$CI\" ] || exit 0\nlint",
            "[ -z \"$CI\" ] && exit 0\nlint",
            "[ -n \"$CI\" ] || { echo skipped; exit 0; }\nlint",
            "if [ -z \"$CI\" ]; then exit 0; fi\nlint",
            "if [ -z \"$CI\" ]; then exit; fi\nlint",
            "if [ -z \"$CI\" ]; then exit $code; fi\nlint",
            "[ -z \"$CI\" ] && exec true\nlint",
            "set -e\n[ -n \"$CI\" ] && lint\necho done",
            "[ -n \"$CI\" ] && set -e\nlint\na",
            "if a; then if b; then c; fi; lint; fi",
            "if a; then lint || exit 1; fi",
            "for one in a b; do lint || exit 1; done",
            "(lint || exit 1)\na",
            "a && lint || exit 1",
            "a && if ! lint; then exit 1; fi\nb",
            "if a; then b; elif lint; then exit 1; fi",
            "check() { lint || exit 1; }\na",
            "check() { if ! lint; then exit 1; fi; }\na",
            "check()\n{ lint || exit 1; }\na",
            "check() {\n  lint || exit 1\n}\na",
            "function check { lint || exit 1; }\na",
            "function check() { lint || exit 1; }\na",
            "check() ( a; lint )",
            "lint || { check() { exit 1; }; }\na",
            "if ! lint; then check() { exit 1; }; fi\na",
            "lint || { [ -z \"$CI\" ] && exit 0; exit 1; }",
            "if ! lint; then [ -z \"$CI\" ] && exit 0; exit 1; fi",
            "if ! lint; then if a; then exit; fi; exit 1; fi",
            "lint || { cat <<END\nexit 1\nEND\n}\na",
        ] {
            assert!(!keeps_the_failure(text), "{text}");
        }
    }

    #[test]
    fn a_test_that_can_fail_the_text_is_told_from_one_that_only_chooses_what_runs() {
        let table: [(&str, &[&str]); 20] = [
            ("[ a ]", &["[ a ]"]),
            ("gen\ntest a", &["test a"]),
            ("! test a", &["! test a"]),
            ("a && [[ b ]]", &["[[ b ]]"]),
            ("[ a ] && b", &["[ a ]"]),
            ("[ a ] || b", &[]),
            ("[ a ] && b\nc", &[]),
            ("if [ a ]; then b; fi", &[]),
            ("if a; then [ b ]; fi", &["[ b ]"]),
            ("[ a ] || exit 1", &["[ a ]"]),
            ("[ a ] || (echo b; exit 1)", &["[ a ]"]),
            ("[ a ] && { echo b; exit 1; }", &["! [ a ]"]),
            ("if [ a ]; then echo b; exit 1; fi", &["! [ a ]"]),
            ("if ! [ a ]; then exit 1; fi", &["[ a ]"]),
            ("if [ a ]; then b; else exit 1; fi", &["[ a ]"]),
            ("if [ a ]; then b || exit 1; fi", &[]),
            ("if [ a ]; then exit 0; fi", &[]),
            ("mkdir a || exit 1; cd b || exit 1", &[]),
            ("while read one; do exit 1; done", &["exit 1"]),
            ("b\nexit $failed", &["exit $failed"]),
        ];
        for (text, expected) in table {
            let found: Vec<String> = commands(text, Some(""))
                .iter()
                .filter(|ran| ran.asserts)
                .map(|ran| {
                    let (_, words) = super::Lead::of(&ran.words);
                    let not = if ran.fails_when_it_passes { "! " } else { "" };
                    format!("{not}{}", words.join(" "))
                })
                .collect();
            assert_eq!(found, expected, "{text}");
        }
    }

    fn keeps_the_failure(text: &str) -> bool {
        let ran = commands(text, Some(""));
        let of_lint = ran
            .iter()
            .find(|ran| ran.words.iter().any(|word| word == "lint"));
        of_lint.unwrap().fails_the_text
    }
}
