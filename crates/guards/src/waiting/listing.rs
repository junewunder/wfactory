use regex::RegexBuilder;

const PS_FLAG_FOR_COLUMNS: char = 'o';
const PS_FLAGS_THAT_ONLY_CHANGE_THE_LOOK: &str = "aAedxufFlwjHhTLcSn";
const COLUMNS_WITH_THE_COMMAND_LINE: [&str; 3] = ["args", "command", "cmd"];
const PS_LONG_FLAGS_THAT_ONLY_CHANGE_THE_LOOK: [&str; 6] = [
    "--sort",
    "--forest",
    "--headers",
    "--no-headers",
    "--no-heading",
    "--cols",
];
const ESCAPED_IN_A_BASIC_PATTERN: &str = "+?|(){}";
const NAMES_OF_GREP: [&str; 3] = ["grep", "egrep", "fgrep"];

pub fn ps_shows_every_command_line(args: &[String]) -> bool {
    let mut every = false;
    let mut full = false;
    let mut columns: Vec<String> = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word.starts_with("--") {
            let name = word.split('=').next().unwrap_or(word);
            if !PS_LONG_FLAGS_THAT_ONLY_CHANGE_THE_LOOK.contains(&name) {
                return false;
            }
            continue;
        }
        let dashed = word.strip_prefix('-');
        let letters = dashed.unwrap_or(word);
        let (look, asked) = match letters.split_once(PS_FLAG_FOR_COLUMNS) {
            Some((look, asked)) => (look, Some(asked)),
            None => (letters, None),
        };
        if !look
            .chars()
            .all(|flag| PS_FLAGS_THAT_ONLY_CHANGE_THE_LOOK.contains(flag))
        {
            return false;
        }
        if dashed.is_some() {
            every |= look.contains(['x', 'e', 'A']);
            full |= look.contains(['f', 'F', 'x', 'u']);
        } else {
            every |= look.contains(['x', 'a']);
            full = true;
        }
        match asked {
            Some("") => columns.extend(words.next().cloned()),
            Some(attached) => columns.push(attached.to_owned()),
            None => {}
        }
    }
    let shows_it = if columns.is_empty() {
        full
    } else {
        columns
            .iter()
            .flat_map(|asked| asked.split([',', ' ']))
            .map(|column| column.split('=').next().unwrap_or(column))
            .any(|column| COLUMNS_WITH_THE_COMMAND_LINE.contains(&column))
    };
    every && shows_it
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Syntax {
    Basic,
    Extended,
    Fixed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Search {
    pub pattern: String,
    pub ignores_case: bool,
    pub inverts: bool,
    pub counts: bool,
    whole_words: bool,
    whole_line: bool,
}

impl Search {
    pub fn of_its_input(program: &str, args: &[String]) -> Option<Search> {
        let mut syntax = match program {
            "grep" => Syntax::Basic,
            "egrep" | "rg" => Syntax::Extended,
            "fgrep" => Syntax::Fixed,
            _ => return None,
        };
        let mut search = Search::default();
        let mut named: Option<String> = None;
        let mut operands: Vec<&String> = Vec::new();
        let mut words = args.iter();
        while let Some(word) = words.next() {
            if word == "--" {
                operands.extend(words.by_ref());
                break;
            }
            if word.len() < 2 || !word.starts_with('-') {
                operands.push(word);
                continue;
            }
            if let Some(long) = word.strip_prefix("--") {
                search.takes(short_form_of(long)?, &mut syntax)?;
                continue;
            }
            for (at, letter) in word.char_indices().skip(1) {
                if letter != 'e' {
                    search.takes(letter, &mut syntax)?;
                    continue;
                }
                let attached = &word[at + 1..];
                let pattern = if attached.is_empty() {
                    words.next()?.clone()
                } else {
                    attached.to_owned()
                };
                if named.replace(pattern).is_some() {
                    return None;
                }
                break;
            }
        }
        let written = match (named, operands.as_slice()) {
            (Some(named), []) => named,
            (None, [only]) => (*only).clone(),
            _ => return None,
        };
        search.pattern = match syntax {
            Syntax::Basic => from_a_basic_pattern(&written),
            Syntax::Extended => written,
            Syntax::Fixed => regex::escape(&written),
        };
        Some(search)
    }

    fn takes(&mut self, flag: char, syntax: &mut Syntax) -> Option<()> {
        match flag {
            'v' => self.inverts = true,
            'i' => self.ignores_case = true,
            'c' => self.counts = true,
            'w' => self.whole_words = true,
            'x' => self.whole_line = true,
            'E' | 'P' => *syntax = Syntax::Extended,
            'F' => *syntax = Syntax::Fixed,
            'G' => *syntax = Syntax::Basic,
            'q' | 's' | 'n' | 'o' | 'a' | 'h' => {}
            _ => return None,
        }
        Some(())
    }

    pub fn matches(&self, line: &str) -> Option<bool> {
        let pattern = &self.pattern;
        let whole = if self.whole_line {
            format!("^({pattern})$")
        } else if self.whole_words {
            format!("\\b({pattern})\\b")
        } else {
            pattern.clone()
        };
        let whole = RegexBuilder::new(&whole)
            .case_insensitive(self.ignores_case)
            .build()
            .ok()?;
        Some(whole.is_match(line))
    }

    pub fn only_drops_the_search_itself(&self) -> bool {
        self.inverts && NAMES_OF_GREP.contains(&self.pattern.trim())
    }
}

fn short_form_of(long: &str) -> Option<char> {
    Some(match long {
        "invert-match" => 'v',
        "ignore-case" => 'i',
        "count" => 'c',
        "word-regexp" => 'w',
        "line-regexp" => 'x',
        "extended-regexp" => 'E',
        "fixed-strings" => 'F',
        "quiet" | "silent" | "line-buffered" => 'q',
        _ if long.starts_with("color") || long.starts_with("colour") => 'q',
        _ => return None,
    })
}

fn from_a_basic_pattern(written: &str) -> String {
    let mut pattern = String::new();
    let mut letters = written.chars();
    let mut in_brackets = false;
    while let Some(letter) = letters.next() {
        match letter {
            '\\' if !in_brackets => match letters.next() {
                Some(next) if ESCAPED_IN_A_BASIC_PATTERN.contains(next) => pattern.push(next),
                Some(next) => pattern.extend([letter, next]),
                None => pattern.push(letter),
            },
            _ if in_brackets || !ESCAPED_IN_A_BASIC_PATTERN.contains(letter) => {
                in_brackets = (in_brackets && letter != ']') || letter == '[';
                pattern.push(letter);
            }
            _ => pattern.extend(['\\', letter]),
        }
    }
    pattern
}

#[cfg(test)]
mod tests {
    use super::*;

    const GREPS_ONE_LINE: &str =
        "line=$1; shift; printf '%s\\n' \"$line\" | grep \"$@\" >/dev/null";

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn ps_is_known_to_show_every_command_line_only_where_it_does() {
        for shows in [
            "aux",
            "-aux",
            "auxww",
            "ax",
            "-ef",
            "-eF",
            "-e -f",
            "axo pid,args",
            "-eo pid,args",
            "-e -o args=",
            "-Ao cmd",
            "-ef --forest",
        ] {
            assert!(ps_shows_every_command_line(&words(shows)), "{shows}");
        }
        for hides in [
            "",
            "-e",
            "-f",
            "-eo pid,comm",
            "-p 12",
            "-fp 12",
            "-C run -f",
            "-u me -f",
            "--pid 1",
        ] {
            assert!(!ps_shows_every_command_line(&words(hides)), "{hides}");
        }
    }

    #[test]
    fn a_search_finds_what_grep_finds() {
        for (args, line) in [
            ("run.sh", "bash run.sh"),
            ("a\\|run", "bash run.sh"),
            ("a|run", "bash run.sh"),
            ("-E a|run", "bash run.sh"),
            ("[r]un.sh", "until [r]un.sh"),
            ("-F run.sh", "bash runish"),
            ("-F [r]un", "bash [r]un"),
            ("-w run", "bash runs"),
            ("-i RUN", "bash run"),
            ("-vi RUN", "bash run"),
            ("--invert-match --ignore-case RUN", "bash run"),
            ("-v -e other", "bash run"),
            ("-x run", "bash run"),
            ("a\\{2\\}", "baab"),
            ("a{2}", "baab"),
            ("[+]x", "+x"),
        ] {
            let args = words(args);
            let found = Search::of_its_input("grep", &args).unwrap();
            let kept = found.matches(line).unwrap() != found.inverts;
            let by_grep = std::process::Command::new("sh")
                .args(["-c", GREPS_ONE_LINE, "sh", line])
                .args(&args)
                .status()
                .unwrap();
            assert_eq!(kept, by_grep.success(), "{args:?} on {line}");
        }
        for not_read in ["x file", "-r x", "-f patterns", "-A 3 x", "-e x -e y"] {
            let found = Search::of_its_input("grep", &words(not_read));
            assert_eq!(found, None, "{not_read}");
        }
    }
}
