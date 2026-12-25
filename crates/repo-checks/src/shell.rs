use crate::paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub words: Vec<String>,
    pub directory: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Word(String),
    Ends,
    Opens,
    Closes,
}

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
            ';' | '&' | '|' | '\n' | '`' => ends = Some(Part::Ends),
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
    parts.push(Part::Ends);
    parts
}

pub fn commands(text: &str, directory: Option<&str>) -> Vec<Ran> {
    let mut ran = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut directory = directory.map(str::to_owned);
    let mut around = Vec::new();
    for part in parts(text) {
        if let Part::Word(word) = part {
            words.push(word);
            continue;
        }
        let words = std::mem::take(&mut words);
        if let [cd, to, ..] = words.as_slice()
            && cd == "cd"
        {
            directory = directory.and_then(|from| paths::joined(&from, to));
        } else if !words.is_empty() {
            ran.push(Ran {
                words,
                directory: directory.clone(),
            });
        }
        match part {
            Part::Opens => around.push(directory.clone()),
            Part::Closes => {
                if let Some(outer) = around.pop() {
                    directory = outer;
                }
            }
            Part::Word(_) | Part::Ends => {}
        }
    }
    ran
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
}
