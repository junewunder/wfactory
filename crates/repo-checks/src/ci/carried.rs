use std::collections::BTreeSet;

use crate::shell;

const FILE: &str = "GITHUB_ENV";
const PRINT: &[&str] = &["echo", "printf"];
const BEFORE_A_COMMAND: &[&str] = &[
    "{", "then", "do", "else", "if", "elif", "while", "until", "!",
];
const PRINTS_NOTHING: &[&str] = &[
    "[", "[[", "test", "cd", "set", "export", "local", "true", ":", "mkdir", "exit", "for", "fi",
    "done",
];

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

fn goes_elsewhere(word: &str) -> bool {
    [">", "1>", "&>"].iter().any(|to| word.starts_with(to))
}

fn prints_nothing(words: &[String]) -> bool {
    PRINTS_NOTHING.contains(&words[0].as_str())
        || words
            .iter()
            .all(|word| name_set_by(&word.replacen("+=", "=", 1)).is_some())
}

#[derive(Debug, Default, Clone)]
struct Output {
    names: Vec<String>,
    has_unread_lines: bool,
    value_ends_at: Option<String>,
}

impl Output {
    fn of_a_print(given: &[String]) -> Self {
        let mut output = Self::default();
        output.takes_a_print(given);
        output
    }

    fn takes_a_print(&mut self, given: &[String]) {
        let text = given.first().map_or("", String::as_str);
        for line in text.replace("\\n", "\n").lines() {
            self.takes_a_line(line);
        }
    }

    fn takes_a_line(&mut self, line: &str) {
        if let Some(end) = &self.value_ends_at {
            if line == end {
                self.value_ends_at = None;
            }
        } else if let Some(name) = name_set_by(line) {
            self.value_ends_at = line[name.len()..].strip_prefix("<<").map(str::to_owned);
            self.names.push(name.to_owned());
        } else {
            self.has_unread_lines |= !line.is_empty();
        }
    }

    fn takes_a_group(&mut self, group: Self) {
        if self.value_ends_at.is_none() {
            self.names.extend(group.names);
            self.has_unread_lines |= group.has_unread_lines;
        }
    }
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

    fn add_output(&mut self, output: Output) {
        self.has_unread_names |= output.has_unread_lines;
        self.add(output.names);
    }

    pub fn add_written_by(&mut self, command: &str) {
        for within in shell::substituted(command) {
            if within.contains(FILE) {
                self.add_written_by(&within);
            }
        }
        let mut ran = shell::commands(&shell::subshells_as_groups(command), None).into_iter();
        let mut groups: Vec<Output> = Vec::new();
        let mut last = None;
        while let Some(shell::Ran { words, .. }) = ran.next() {
            let piped = last.take();
            let before = words
                .iter()
                .take_while(|word| BEFORE_A_COMMAND.contains(&word.as_str()))
                .count();
            let (before, words) = words.split_at(before);
            groups.extend(
                before
                    .iter()
                    .filter(|word| *word == "{")
                    .map(|_| Output::default()),
            );
            let Some(program) = words.first() else {
                continue;
            };
            let given = printed(words);
            let writes_to_it = words.iter().any(|word| word.contains(FILE));
            let mut output = if program == "}" {
                let mut group = groups.pop().unwrap_or_default();
                group.has_unread_lines |= group.value_ends_at.take().is_some();
                Some(group)
            } else {
                given.map(Output::of_a_print)
            };
            if writes_to_it {
                if let Some(end) = delimiter(words).filter(|_| program == "cat") {
                    let mut text = Output::default();
                    ran.by_ref()
                        .take_while(|line| line.words != [end.as_str()])
                        .for_each(|line| text.takes_a_line(&line.words[0]));
                    output = Some(text);
                } else if program == "tee" {
                    output = piped;
                }
                self.add_output(output.unwrap_or_default());
                continue;
            }
            if words.iter().skip(1).any(|word| goes_elsewhere(word)) {
                continue;
            }
            if let Some(group) = groups.last_mut() {
                match (&output, given) {
                    (_, Some(given)) => group.takes_a_print(given),
                    (Some(inner), None) => group.takes_a_group(inner.clone()),
                    (None, None) => {
                        group.has_unread_lines |=
                            group.value_ends_at.is_none() && !prints_nothing(words);
                    }
                }
            }
            last = output;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Carried;

    #[test]
    fn the_names_a_command_sets_for_later_steps_are_read_or_said_to_be_unread() {
        let table: [(&str, &[&str], bool); 45] = [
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
            ("(echo A=1; echo B=2) >> $GITHUB_ENV", &["A", "B"], false),
            ("(cd a; echo A=1; ./b.sh) >> $GITHUB_ENV", &["A"], true),
            (
                "(echo A=1; echo B=2) | tee -a $GITHUB_ENV",
                &["A", "B"],
                false,
            ),
            (
                "(echo A=1; echo B=2) 2>&1 >> $GITHUB_ENV",
                &["A", "B"],
                false,
            ),
            ("echo A=1; (echo B=2) >> $GITHUB_ENV", &["B"], false),
            (
                "( (echo A=1); echo \")\"; echo B=2 ) >> $GITHUB_ENV",
                &["A", "B"],
                true,
            ),
            ("{ echo A=1; ./b.sh; } >> $GITHUB_ENV", &["A"], true),
            ("{ echo A=1; ./b.sh; } | tee -a $GITHUB_ENV", &["A"], true),
            ("{ echo A=1; ./b.sh > c; } >> $GITHUB_ENV", &["A"], false),
            ("{ echo A=1; ./b.sh 2> c; } >> $GITHUB_ENV", &["A"], true),
            (
                "{ echo A=1 2> c; echo B=2 >&2; } >> $GITHUB_ENV",
                &["A"],
                false,
            ),
            ("{ echo A=1; echo \"$rest\"; } >> $GITHUB_ENV", &["A"], true),
            (
                "{ echo A=1; { ./b.sh; }; echo B=2; } >> $GITHUB_ENV",
                &["A", "B"],
                true,
            ),
            (
                "{ echo A=1; { ./b.sh; } > c; echo B=2; } >> $GITHUB_ENV",
                &["A", "B"],
                false,
            ),
            (
                "{ echo A=1; (./b.sh) > c; echo B=2; } >> $GITHUB_ENV",
                &["A", "B"],
                false,
            ),
            (
                "{ v=1; v+=2; a=(x y); if [ $v ]; then echo A=$v; fi; } >> $GITHUB_ENV",
                &["A"],
                false,
            ),
            (
                "{ if ./b.sh; then echo A=1; fi; } >> $GITHUB_ENV",
                &["A"],
                true,
            ),
            ("{ echo 'A<<END'; cat a; } >> $GITHUB_ENV", &["A"], true),
            (
                "{ echo 'A<<END'; echo B=1; echo END; } >> $GITHUB_ENV",
                &["A"],
                false,
            ),
            (
                "printf 'A=1\\n%s\\n' \"$rest\" >> $GITHUB_ENV",
                &["A"],
                true,
            ),
            (
                "printf 'A<<E\\n%s\\nE\\n' \"$a\" >> $GITHUB_ENV",
                &["A"],
                false,
            ),
            ("cat <<EOF >> $GITHUB_ENV\nA=1\n$rest\nEOF", &["A"], true),
            ("v=$(echo A=1 >> $GITHUB_ENV)", &["A"], false),
            ("echo A=$(a \")\" | b)$(c) >> $GITHUB_ENV", &["A"], false),
            ("f () { ./b.sh; }; echo A=1 >> $GITHUB_ENV", &["A"], false),
            ("if ($x) { echo \"A=1\" >> $env:GITHUB_ENV }", &["A"], false),
            (
                "if \"%X%\"==\"a\" (\n  echo A=1>> %GITHUB_ENV%\n) else (\n  echo B=2>> %GITHUB_ENV%\n)",
                &["A", "B"],
                false,
            ),
            (
                "# don't (\necho A=1 >> $GITHUB_ENV # (it's here)",
                &["A"],
                false,
            ),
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
