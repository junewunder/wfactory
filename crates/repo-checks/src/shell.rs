use crate::paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub words: Vec<String>,
    pub directory: Option<String>,
    pub fails_the_text: bool,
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
    Ends(Joint),
    Opens,
    Closes,
}

const OPEN_A_COMPOUND: &[&str] = &[
    "if", "while", "until", "for", "case", "select", "function", "{",
];
const CLOSE_A_COMPOUND: &[&str] = &["fi", "done", "esac", "}"];
const LEAVE: &[&str] = &["exit", "return", "exec"];

fn parts(text: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = text.chars().peekable();
    let mut before = None;
    while let Some(c) = chars.next() {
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
            '&' | '`' => ends = Some(Part::Ends(Joint::Loses)),
            ';' | '\n' => ends = Some(Part::Ends(Joint::Next)),
            '(' => ends = Some(Part::Opens),
            ')' => ends = Some(Part::Closes),
            c if c.is_whitespace() => parts.extend(word.take().map(Part::Word)),
            c => word.get_or_insert_default().push(c),
        }
        if let Some(end) = ends {
            parts.extend(word.take().map(Part::Word));
            parts.push(end);
        }
        before = Some(c);
    }
    parts.extend(word.map(Part::Word));
    parts.push(Part::Ends(Joint::Next));
    parts
}

struct Command {
    ran: Option<Ran>,
    joint: Joint,
    is_plain: bool,
    exits_on_error: bool,
}

#[derive(Default)]
struct Standing {
    compounds: usize,
    substitutions: Vec<bool>,
    follows_a_substitution: bool,
    exits_on_error: bool,
    goes_no_further: bool,
}

impl Standing {
    fn is_plain(&self) -> bool {
        self.compounds == 0
            && !self.goes_no_further
            && !self.follows_a_substitution
            && !self.substitutions.contains(&true)
    }

    fn takes(&mut self, words: &[String], before: Option<Joint>) -> bool {
        let (Some(first), Some(last)) = (words.first(), words.last()) else {
            return false;
        };
        let opens = OPEN_A_COMPOUND.contains(&first.as_str()) || (words.len() > 1 && last == "{");
        self.compounds += usize::from(opens);
        let is_plain = self.is_plain() && first != "!";
        if CLOSE_A_COMPOUND.contains(&first.as_str()) {
            self.compounds = self.compounds.saturating_sub(1);
        }
        if first == "set" && is_plain {
            self.sets(&words[1..]);
        }
        let always_runs = !matches!(before, Some(Joint::And | Joint::Or));
        let reads_a_text = words
            .iter()
            .any(|word| word.starts_with("<<") && !word.starts_with("<<<"));
        self.goes_no_further |=
            reads_a_text || (is_plain && always_runs && LEAVE.contains(&first.as_str()));
        is_plain
    }

    fn sets(&mut self, options: &[String]) {
        for option in options {
            if option == "errexit" || (is_short(option, '-') && option.contains('e')) {
                self.exits_on_error = true;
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

fn those_that_fail_the_text(commands: Vec<Command>) -> Vec<Ran> {
    let mut ran = Vec::new();
    let lists = commands.len();
    let mut from = 0;
    let ends: Vec<usize> = commands
        .iter()
        .enumerate()
        .filter(|(_, command)| matches!(command.joint, Joint::Next | Joint::Loses))
        .map(|(at, _)| at + 1)
        .collect();
    let mut commands = commands.into_iter();
    for end in ends {
        let list: Vec<Command> = commands.by_ref().take(end - from).collect();
        from = end;
        let is_the_last_list = end == lists;
        let is_lost = list
            .iter()
            .any(|command| matches!(command.joint, Joint::Or | Joint::Loses));
        let of_the_list = list.len();
        for (at, command) in list.into_iter().enumerate() {
            let ends_the_text =
                is_the_last_list || (command.exits_on_error && at + 1 == of_the_list);
            ran.extend(command.ran.map(|ran| Ran {
                fails_the_text: command.is_plain
                    && !is_lost
                    && command.joint != Joint::Pipe
                    && ends_the_text,
                ..ran
            }));
        }
    }
    ran
}

pub fn commands(text: &str, directory: Option<&str>) -> Vec<Ran> {
    let mut commands: Vec<Command> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut directory = directory.map(str::to_owned);
    let mut around = Vec::new();
    let mut standing = Standing::default();
    let mut just_closed = false;
    for part in parts(text) {
        if let Part::Word(word) = part {
            words.push(word);
            continue;
        }
        let words = std::mem::take(&mut words);
        let is_a_substitution = words.last().is_some_and(|word| word.ends_with('$'));
        let joint = match part {
            Part::Ends(joint) => joint,
            Part::Opens if !words.is_empty() => Joint::Loses,
            _ => Joint::Next,
        };
        if words.is_empty() {
            if let Some(last) = commands.last_mut().filter(|_| just_closed) {
                last.joint = joint;
            }
        } else {
            let is_plain = standing.takes(&words, commands.last().map(|last| last.joint));
            let moves_to = match words.as_slice() {
                [cd, to, ..] if cd == "cd" => Some(to),
                _ => None,
            };
            let ran = match moves_to {
                Some(to) => {
                    directory = directory.and_then(|from| paths::joined(&from, to));
                    None
                }
                None => Some(Ran {
                    words,
                    directory: directory.clone(),
                    fails_the_text: false,
                }),
            };
            commands.push(Command {
                ran,
                joint,
                is_plain,
                exits_on_error: standing.exits_on_error,
            });
        }
        just_closed = part == Part::Closes;
        match part {
            Part::Opens => {
                around.push(directory.clone());
                standing.substitutions.push(is_a_substitution);
            }
            Part::Closes => {
                if let Some(outer) = around.pop() {
                    directory = outer;
                }
                standing.follows_a_substitution = standing.substitutions.pop() == Some(true);
            }
            Part::Ends(_) => standing.follows_a_substitution = false,
            Part::Word(_) => {}
        }
    }
    those_that_fail_the_text(commands)
}

pub fn exiting_on_error(text: &str, does_so: bool) -> String {
    let first = if does_so { "set -e\n" } else { "" };
    format!("{first}{text}")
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
    use super::commands;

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
        ] {
            assert!(!keeps_the_failure(text), "{text}");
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
