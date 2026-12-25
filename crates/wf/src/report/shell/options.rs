const ENDS_THE_OPTIONS: &str = "--";
const TURNS_OFF: &str = "no-";
const TAKES_A_VALUE: char = '=';
const MAY_HAVE_A_VALUE_ATTACHED: char = '?';
const NOT_READ_HERE: char = '!';

#[derive(Debug, Clone, Copy)]
pub(super) struct Options(pub(super) &'static [&'static str]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Value {
    Never,
    Attached,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Known {
    long: &'static str,
    letter: Option<char>,
    value: Value,
    is_read_here: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Given {
    option: Known,
    on: bool,
    value: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Words {
    given: Vec<Given>,
    operands: Vec<String>,
    ended_after: Option<usize>,
}

impl Known {
    fn written(entry: &'static str) -> Known {
        let named = entry.trim_end_matches(NOT_READ_HERE);
        let is_read_here = named == entry;
        let (named, value) = match (
            named.strip_suffix(TAKES_A_VALUE),
            named.strip_suffix(MAY_HAVE_A_VALUE_ATTACHED),
        ) {
            (Some(named), _) => (named, Value::Always),
            (_, Some(named)) => (named, Value::Attached),
            (None, None) => (named, Value::Never),
        };
        let (long, letter) = named.split_once('/').unwrap_or((named, ""));
        Known {
            long,
            letter: letter.chars().next(),
            value,
            is_read_here,
        }
    }

    fn is_called(&self, name: &str) -> bool {
        if self.long.is_empty() {
            let mut letters = name.chars();
            letters.next() == self.letter && letters.next().is_none()
        } else {
            self.long == name
        }
    }

    fn turned_off(&self) -> String {
        self.long
            .strip_prefix(TURNS_OFF)
            .map_or_else(|| format!("{TURNS_OFF}{}", self.long), str::to_owned)
    }
}

impl Options {
    fn known(self) -> impl Iterator<Item = Known> {
        self.0.iter().map(|entry| Known::written(entry))
    }

    fn long(self, name: &str) -> Option<(Known, bool)> {
        if name.is_empty() {
            return None;
        }
        let spelled: Vec<(String, Known, bool)> = self
            .known()
            .filter(|option| !option.long.is_empty())
            .flat_map(|option| {
                [
                    (option.long.to_owned(), option, true),
                    (option.turned_off(), option, false),
                ]
            })
            .collect();
        let is_whole = |on: bool| {
            spelled
                .iter()
                .find(move |(whole, _, is_on)| whole == name && *is_on == on)
        };
        if let Some((_, option, on)) = is_whole(true).or_else(|| is_whole(false)) {
            return Some((*option, *on));
        }
        let mut shortened = spelled.iter().filter(|(whole, ..)| whole.starts_with(name));
        match (shortened.next(), shortened.next()) {
            (Some((_, option, on)), None) => Some((*option, *on)),
            _ => None,
        }
    }

    pub(super) fn read(self, args: &[String]) -> Option<Words> {
        let words = self.read_as_written(args)?;
        let is_whole = words.given.iter().all(|given| given.option.is_read_here)
            && !words.operands.iter().any(|word| the_shell_changes(word));
        is_whole.then_some(words)
    }

    pub(super) fn read_as_written(self, args: &[String]) -> Option<Words> {
        let mut words = Words::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if words.ended_after.is_some() {
                words.operands.push(arg.clone());
            } else if arg == ENDS_THE_OPTIONS {
                words.ended_after = Some(words.operands.len());
            } else if let Some(long) = arg.strip_prefix(ENDS_THE_OPTIONS) {
                let (name, attached) = match long.split_once('=') {
                    Some((name, value)) => (name, Some(value.to_owned())),
                    None => (long, None),
                };
                let (option, on) = self.long(name)?;
                let value = match (option.value, on) {
                    (Value::Always, true) => Some(match attached {
                        Some(value) => value,
                        None => args.next()?.clone(),
                    }),
                    (Value::Attached, true) => attached,
                    (Value::Never, _) | (_, false) if attached.is_some() => return None,
                    (Value::Never, _) | (_, false) => None,
                };
                words.given.push(Given { option, on, value });
            } else if let Some(letters) = arg.strip_prefix('-').filter(|rest| !rest.is_empty()) {
                self.read_letters(letters, &mut args, &mut words)?;
            } else {
                words.operands.push(arg.clone());
            }
        }
        Some(words)
    }

    fn read_letters<'a>(
        self,
        letters: &str,
        args: &mut impl Iterator<Item = &'a String>,
        words: &mut Words,
    ) -> Option<()> {
        for (at, letter) in letters.char_indices() {
            let option = self.known().find(|option| option.letter == Some(letter))?;
            let rest = &letters[at + letter.len_utf8()..];
            let attached = (!rest.is_empty()).then(|| rest.to_owned());
            let value = match option.value {
                Value::Never => None,
                Value::Attached => attached,
                Value::Always => Some(match attached {
                    Some(value) => value,
                    None => args.next()?.clone(),
                }),
            };
            words.given.push(Given {
                option,
                on: true,
                value,
            });
            if option.value != Value::Never {
                break;
            }
        }
        Some(())
    }
}

pub(super) fn the_shell_changes(word: &str) -> bool {
    let expands_a_variable = word.match_indices('$').any(|(at, _)| {
        word[at + 1..]
            .starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '{' | '(' | '@'))
    });
    let is_several_words = word.match_indices('{').any(|(at, _)| {
        word[at..]
            .split_once('}')
            .is_some_and(|(inside, _)| inside.contains(',') || inside.contains(".."))
    });
    expands_a_variable || is_several_words || word.contains(['`', '\\'])
}

impl Words {
    fn last(&self, name: &str) -> Option<&Given> {
        self.given
            .iter()
            .rfind(|given| given.option.is_called(name))
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.last(name).is_some_and(|given| given.on)
    }

    pub(super) fn turns_off(&self, name: &str) -> bool {
        self.last(name).is_some_and(|given| !given.on)
    }

    pub(super) fn has_any(&self, names: &[&str]) -> bool {
        names.iter().any(|name| self.has(name))
    }

    pub(super) fn has_only(&self, names: &[&str]) -> bool {
        self.given
            .iter()
            .all(|given| names.iter().any(|name| given.option.is_called(name)))
    }

    pub(super) fn values<'w>(&'w self, name: &'w str) -> impl Iterator<Item = &'w str> {
        self.given
            .iter()
            .filter(move |given| given.on && given.option.is_called(name))
            .filter_map(|given| given.value.as_deref())
    }

    pub(super) fn value(&self, name: &str) -> Option<&str> {
        self.last(name)
            .filter(|given| given.on)
            .and_then(|given| given.value.as_deref())
    }

    pub(super) fn times(&self, name: &str) -> usize {
        self.given
            .iter()
            .rev()
            .filter(|given| given.option.is_called(name))
            .take_while(|given| given.on)
            .count()
    }

    pub(super) fn operands(&self) -> &[String] {
        &self.operands
    }

    pub(super) fn around_the_dashes(&self) -> Option<(&[String], &[String])> {
        self.ended_after.map(|at| self.operands.split_at(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KNOWN: Options = Options(&[
        "force/f",
        "force-with-lease?",
        "message/m=",
        "gpg-sign/S?",
        "no-verify/n",
        "/b=",
        "chmod=!",
    ]);

    fn read(line: &str) -> Option<Words> {
        let args: Vec<String> = line.split(' ').map(str::to_owned).collect();
        KNOWN.read(&args)
    }

    #[test]
    fn a_value_is_told_from_an_operand() {
        let words = read("-fm -f a -Skey -b x --message=y --force-with-lease b -- -f").unwrap();
        assert_eq!(words.times("force"), 1);
        assert_eq!(words.values("message").collect::<Vec<_>>(), ["-f", "y"]);
        assert_eq!(words.value("gpg-sign"), Some("key"));
        assert_eq!(words.value("b"), Some("x"));
        assert_eq!(words.value("force-with-lease"), None);
        assert!(words.has("force-with-lease"));
        assert_eq!(words.operands(), ["a", "b", "-f"]);
        assert_eq!(words.around_the_dashes().unwrap().1, ["-f"]);
    }

    #[test]
    fn a_long_option_may_be_shortened_or_turned_off_as_git_allows() {
        assert!(read("--mess x").unwrap().has("message"));
        assert!(!read("-f --no-force").unwrap().has("force"));
        assert!(read("--no-verify").unwrap().has("no-verify"));
        assert!(!read("-n --verify").unwrap().has("no-verify"));
        assert_eq!(read("--forc"), None);
    }

    #[test]
    fn an_option_the_table_spells_out_wins_over_another_one_turned_off() {
        for table in [["keep?", "no-keep="], ["no-keep=", "keep?"]] {
            let read = |arg: &str| Options(Vec::leak(table.to_vec())).read(&[arg.to_owned()]);
            assert_eq!(read("--no-keep=x").unwrap().value("no-keep"), Some("x"));
            assert_eq!(read("--keep=x").unwrap().value("keep"), Some("x"));
        }
    }

    #[test]
    fn what_the_table_cannot_read_is_not_guessed_at() {
        for line in [
            "--wat",
            "-fz",
            "-m",
            "--force=x",
            "--chmod=+x a",
            "$FILES",
            "$(cat list)",
            "`cat list`",
            "src/{a,b}.rs",
            r"src/a.rs\nsrc/b.rs",
        ] {
            assert_eq!(read(line), None, "{line}");
        }
        for line in ["stash@{0}", "a$", "HEAD^{commit}", "-m $(cat"] {
            assert!(read(line).is_some(), "{line}");
        }
    }
}
