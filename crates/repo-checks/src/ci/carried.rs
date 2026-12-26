use std::collections::BTreeSet;

use crate::shell;

const FILE: &str = "GITHUB_ENV";
const PRINT: &[&str] = &["echo", "printf"];
const BEFORE_A_COMMAND: &[&str] = &["{", "then", "do", "else"];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Carried {
    pub names: BTreeSet<String>,
    pub has_unread_names: bool,
}

fn name_set_by(line: &str) -> Option<&str> {
    let end = line.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))?;
    let (name, after) = line.split_at(end);
    let is_set = after.starts_with('=') || after.starts_with("<<");
    let is_a_name = name.starts_with(|c: char| !c.is_ascii_digit());
    (is_set && is_a_name).then_some(name)
}

fn printed(words: &[String]) -> Option<&[String]> {
    let (program, given) = words.split_first()?;
    let flags = given
        .iter()
        .take_while(|word| word.starts_with('-'))
        .count();
    PRINT.contains(&program.as_str()).then_some(&given[flags..])
}

fn names_printed(given: &[String]) -> Vec<String> {
    let Some(text) = given.first() else {
        return Vec::new();
    };
    text.replace("\\n", "\n")
        .lines()
        .filter_map(name_set_by)
        .map(str::to_owned)
        .collect()
}

fn delimiter(words: &[String]) -> Option<String> {
    let at = words.iter().position(|word| word.starts_with("<<"))?;
    let beside = words[at].trim_start_matches("<<").trim_start_matches('-');
    if beside.is_empty() {
        words.get(at + 1).cloned()
    } else {
        Some(beside.to_owned())
    }
}

impl Carried {
    pub fn add(&mut self, names: Vec<String>) {
        self.has_unread_names |= names.is_empty();
        self.names.extend(names);
    }

    pub fn add_written_by_another_language(&mut self, command: &str) {
        self.has_unread_names |= command.contains(FILE);
    }

    pub fn add_written_by(&mut self, command: &str) {
        let mut ran = shell::commands(command, None).into_iter();
        let mut in_the_group = Vec::new();
        let mut last = Vec::new();
        let mut was_just_printed = false;
        while let Some(shell::Ran { words, .. }) = ran.next() {
            if words[0] == "{" {
                in_the_group.clear();
            }
            let before = words
                .iter()
                .take_while(|word| BEFORE_A_COMMAND.contains(&word.as_str()))
                .count();
            let words = &words[before..];
            let Some(program) = words.first() else {
                continue;
            };
            let given = printed(words);
            let writes_to_it = words.iter().any(|word| word.contains(FILE));
            if writes_to_it {
                let names = if let Some(given) = given {
                    names_printed(given)
                } else if program == "}" {
                    std::mem::take(&mut in_the_group)
                } else if program.starts_with('>') || (program == "tee" && was_just_printed) {
                    std::mem::take(&mut last)
                } else if let Some(end) = delimiter(words).filter(|_| program == "cat") {
                    ran.by_ref()
                        .take_while(|line| line.words != [end.as_str()])
                        .filter_map(|line| name_set_by(&line.words[0]).map(str::to_owned))
                        .collect()
                } else {
                    Vec::new()
                };
                self.add(names);
            } else if let Some(given) = given {
                let goes_elsewhere = given.iter().skip(1).any(|word| word.contains('>'));
                last = if goes_elsewhere {
                    Vec::new()
                } else {
                    names_printed(given)
                };
                in_the_group.extend(last.iter().cloned());
            }
            was_just_printed = given.is_some();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Carried;

    #[test]
    fn the_names_a_command_sets_for_later_steps_are_read_or_said_to_be_unread() {
        let table: [(&str, &[&str], bool); 17] = [
            ("echo \"A=$(./a.sh)\" >> \"$GITHUB_ENV\"", &["A"], false),
            ("echo A=$(a | b) >> $GITHUB_ENV", &["A"], false),
            ("echo A=1>>${GITHUB_ENV}", &["A"], false),
            ("echo A=1 | tee -a $GITHUB_ENV", &["A"], false),
            (
                "printf 'A=%s\\nB=2\\n' x >> $GITHUB_ENV",
                &["A", "B"],
                false,
            ),
            ("if x; then echo A=1 >> $GITHUB_ENV; fi", &["A"], false),
            (
                "{\n  echo 'A<<END'\n  cat a\n  echo END\n  echo B=1\n} >> $GITHUB_ENV",
                &["A", "B"],
                false,
            ),
            (
                "cat <<EOF >> $GITHUB_ENV\nA=1\nB=2\nEOF\nC=3",
                &["A", "B"],
                false,
            ),
            ("cat >> $GITHUB_ENV << 'EOF'\nA=1\nEOF", &["A"], false),
            (
                "echo a=1 >> $GITHUB_OUTPUT; echo B=1 >> $GITHUB_ENV",
                &["B"],
                false,
            ),
            ("echo A=1; cat b | tee -a $GITHUB_ENV", &[], true),
            ("./a.sh >> $GITHUB_ENV", &[], true),
            ("echo \"$name=1\" >> $GITHUB_ENV", &[], true),
            ("printf '%s=%s' A 1 >> $GITHUB_ENV", &[], true),
            (
                "echo A=1 >> $GITHUB_ENV\ncat .env >> $GITHUB_ENV",
                &["A"],
                true,
            ),
            ("A=1 make # not in $GITHUB_ENV", &[], false),
            ("", &[], false),
        ];
        for (command, names, has_unread_names) in table {
            let mut carried = Carried::default();
            carried.add_written_by(command);
            let found: Vec<&str> = carried.names.iter().map(String::as_str).collect();
            assert_eq!(found, names, "{command}");
            assert_eq!(carried.has_unread_names, has_unread_names, "{command}");
        }
    }
}
