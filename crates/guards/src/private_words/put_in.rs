use std::iter::Peekable;
use std::str::Chars;

use crate::sent_out::Flags;

const STARTS_A_NEW_WORD: char = ' ';
const ENDS_A_COMMAND_OF_SED: [char; 3] = [';', '\n', '}'];
const OPENS_A_PATTERN_OF_PERL: [char; 6] = ['/', '|', '#', '!', ',', '@'];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Sed,
    Awk,
    Perl,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PutIn {
    pub text: String,
    pub is_understood: bool,
}

struct Escapes {
    white_space: &'static str,
    changes_the_case: &'static str,
    not_understood: &'static str,
}

impl Language {
    pub fn of(program: &str) -> Option<Language> {
        match program {
            "sed" | "gsed" => Some(Language::Sed),
            "awk" | "gawk" | "mawk" => Some(Language::Awk),
            "perl" => Some(Language::Perl),
            _ => None,
        }
    }

    pub fn flags(self) -> Flags {
        match self {
            Language::Sed => Flags {
                text: &["-e", "--expression"],
                file: &["-f", "--file"],
                other_with_a_value: &["-l", "--line-length"],
            },
            Language::Awk => Flags {
                text: &["-e", "--source"],
                file: &["-f", "--file"],
                other_with_a_value: &["-F", "-v", "--field-separator", "--assign"],
            },
            Language::Perl => Flags {
                text: &["-e", "-E"],
                file: &[],
                other_with_a_value: &["-M", "-m", "-I", "-F"],
            },
        }
    }

    fn escapes(self) -> Escapes {
        match self {
            Language::Sed => Escapes {
                white_space: "nrtfva",
                changes_the_case: "LUluE",
                not_understood: "cdox",
            },
            Language::Awk => Escapes {
                white_space: "nrtfvab",
                changes_the_case: "",
                not_understood: "01234567xu",
            },
            Language::Perl => Escapes {
                white_space: "nrtfabe",
                changes_the_case: "LUluEQ",
                not_understood: "0coxN",
            },
        }
    }

    pub fn put_in_by(self, script: &str) -> PutIn {
        let mut put_in = PutIn {
            text: String::new(),
            is_understood: true,
        };
        let letters = script.chars().peekable();
        match self {
            Language::Sed => put_in.by_sed(letters),
            Language::Awk => put_in.by_awk(letters),
            Language::Perl => put_in.by_perl(letters),
        }
        put_in
    }
}

fn up_to(delimiter: char, letters: &mut Peekable<Chars<'_>>) -> String {
    let mut text = String::new();
    read_up_to(delimiter, letters, &mut text);
    text
}

fn read_up_to(delimiter: char, letters: &mut Peekable<Chars<'_>>, text: &mut String) -> bool {
    while let Some(letter) = letters.next() {
        if letter == delimiter {
            return true;
        }
        if letter != '\\' {
            text.push(letter);
            continue;
        }
        let escaped = letters.next();
        if escaped != Some(delimiter) || delimiter == '\n' {
            text.push(letter);
        }
        text.extend(escaped);
    }
    false
}

fn skip_the_command(letters: &mut Peekable<Chars<'_>>) {
    while letters
        .next_if(|letter| !ENDS_A_COMMAND_OF_SED.contains(letter))
        .is_some()
    {}
}

fn skip_awk_pattern(letters: &mut Peekable<Chars<'_>>) -> bool {
    let mut in_brackets = false;
    let mut is_understood = true;
    while let Some(letter) = letters.next_if(|&letter| letter != '\n') {
        match letter {
            '/' if in_brackets => is_understood = false,
            '/' => return is_understood,
            '[' if !in_brackets => {
                in_brackets = true;
                letters.next_if_eq(&'^');
                letters.next_if_eq(&']');
            }
            '[' if letters.next_if_eq(&':').is_some() => {
                while letters.next_if(char::is_ascii_alphabetic).is_some() {}
                if letters.next_if_eq(&':').is_some() {
                    letters.next_if_eq(&']');
                }
            }
            ']' => in_brackets = false,
            '\\' => {
                letters.next_if(|&letter| letter != '\n');
            }
            _ => {}
        }
    }
    false
}

impl PutIn {
    fn takes_an_escape(&mut self, language: Language, letters: &mut Peekable<Chars<'_>>) {
        let escapes = language.escapes();
        let Some(letter) = letters.next() else {
            return;
        };
        if language == Language::Awk
            && letter == '\\'
            && letters.next_if(char::is_ascii_digit).is_some()
        {
            self.text.push(STARTS_A_NEW_WORD);
        } else if escapes.not_understood.contains(letter) {
            self.is_understood = false;
            self.text.push(letter);
        } else if letter == 'n' {
            self.text.push('\n');
        } else if escapes.white_space.contains(letter) || letter.is_ascii_digit() {
            self.text.push(STARTS_A_NEW_WORD);
        } else if !escapes.changes_the_case.contains(letter) {
            self.text.push(letter);
        }
    }

    fn takes_a_line(&mut self, language: Language, written: &str) {
        let mut letters = written.chars().peekable();
        while let Some(letter) = letters.next() {
            if letter == '\\' {
                self.takes_an_escape(language, &mut letters);
            } else {
                self.text.push(letter);
            }
        }
        self.text.push('\n');
    }

    fn by_sed(&mut self, mut letters: Peekable<Chars<'_>>) {
        while let Some(letter) = letters.next() {
            match letter {
                '/' => {
                    up_to('/', &mut letters);
                }
                '\\' => {
                    if let Some(delimiter) = letters.next() {
                        up_to(delimiter, &mut letters);
                    }
                }
                's' | 'y' => {
                    if let Some(delimiter) = letters.next() {
                        up_to(delimiter, &mut letters);
                        self.takes_a_line(Language::Sed, &up_to(delimiter, &mut letters));
                    }
                    while letters.next_if(char::is_ascii_alphanumeric).is_some() {}
                }
                'a' | 'i' | 'c' => {
                    let given = up_to('\n', &mut letters);
                    let given = given.trim_start_matches([' ', '\t']);
                    let given = given.strip_prefix('\\').unwrap_or(given);
                    self.takes_a_line(Language::Sed, given);
                }
                'r' | 'R' | 'e' => {
                    self.is_understood = false;
                    skip_the_command(&mut letters);
                }
                ':' | 'b' | 't' | 'T' => skip_the_command(&mut letters),
                'w' | 'W' | '#' => {
                    up_to('\n', &mut letters);
                }
                _ => {}
            }
        }
    }

    pub fn takes_awk_assignments(&mut self, options: &[(&str, String)]) {
        for (flag, assignment) in options {
            if matches!(*flag, "-v" | "--assign")
                && let Some((_, value)) = assignment.split_once('=')
            {
                self.takes_a_line(Language::Awk, value);
            }
        }
    }

    fn by_awk(&mut self, mut letters: Peekable<Chars<'_>>) {
        let mut can_start_pattern = true;
        let in_word = |letter: &char| letter.is_alphanumeric() || *letter == '_';
        let mut word = String::new();
        while let Some(letter) = letters.next() {
            match letter {
                '#' => while letters.next_if(|&letter| letter != '\n').is_some() {},
                '/' if can_start_pattern => {
                    self.is_understood &= skip_awk_pattern(&mut letters);
                    can_start_pattern = false;
                }
                '"' => {
                    let mut text = String::new();
                    self.is_understood &= read_up_to('"', &mut letters, &mut text);
                    self.takes_a_line(Language::Awk, &text);
                    can_start_pattern = false;
                }
                '+' | '-' if letters.next_if_eq(&letter).is_some() => can_start_pattern = false,
                _ if in_word(&letter) => {
                    word.clear();
                    word.push(letter);
                    while let Some(next) = letters.next_if(in_word) {
                        word.push(next);
                    }
                    can_start_pattern = matches!(
                        word.as_str(),
                        "case" | "do" | "else" | "exit" | "in" | "print" | "printf" | "return"
                    );
                }
                '\\' if letters.next_if_eq(&'\n').is_some() => {}
                '\n' => can_start_pattern = true,
                space if space.is_whitespace() => {}
                _ => can_start_pattern = !matches!(letter, ')' | ']' | '.'),
            }
        }
    }

    fn by_perl(&mut self, mut letters: Peekable<Chars<'_>>) {
        while let Some(letter) = letters.next() {
            let goes_on = self.text.ends_with(|before: char| {
                before.is_alphanumeric() || ['_', '$', '@', '%', '-', '>'].contains(&before)
            });
            if letter == '\\' {
                self.takes_an_escape(Language::Perl, &mut letters);
                continue;
            }
            if letter == '$' && letters.next_if(char::is_ascii_digit).is_some() {
                self.text.push(STARTS_A_NEW_WORD);
                continue;
            }
            self.text.push(letter);
            if letter == 's'
                && !goes_on
                && let Some(delimiter) =
                    letters.next_if(|next| OPENS_A_PATTERN_OF_PERL.contains(next))
            {
                up_to(delimiter, &mut letters);
                self.text.push('\n');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_a_script_that_changes_text_only_what_it_puts_in_is_text() {
        for (language, script, put_in) in [
            (Language::Sed, "s/one/two/g", "two\n"),
            (Language::Sed, "1,3s|a/b|c\\|d|;s/x/y/", "c|d\ny\n"),
            (Language::Sed, "/one/d; $a two", "two\n"),
            (Language::Sed, "/one/s//two/p;y/a/b/", "two\nb\n"),
            (Language::Sed, ":a;N;$!ba;s/\\n/ and /g", " and \n"),
            (Language::Awk, "/one/ {print \"two\", $1}", "two\n"),
            (Language::Perl, "s/one/two/; $s/2", "s\ntwo/; $s/2"),
        ] {
            let read = language.put_in_by(script);
            assert_eq!(read.text, put_in, "{script}");
            assert!(read.is_understood, "{script}");
        }
    }

    #[test]
    fn an_escape_in_what_is_put_in_is_what_the_program_makes_of_it() {
        for (language, script, put_in) in [
            (
                Language::Sed,
                "s/a/b\\nc\\td\\/e\\.f\\qg/",
                "b\nc d/e.fqg\n",
            ),
            (Language::Sed, "s/a/\\1b\\&\\\\n\\uc/", " b&\\nc\n"),
            (Language::Sed, "s/a/b\\\nc/", "b\nc\n"),
            (Language::Sed, "a\\\nb\\tc\\\nd", "\nb c\nd\n"),
            (Language::Sed, "a\\text", "text\n"),
            (Language::Sed, "i b\\nc", "b\nc\n"),
            (Language::Awk, "{print \"a\\tb\\\"c\\\\1d\"}", "a b\"c d\n"),
            (Language::Perl, "s/a/$1b\\nc\\/d\\te/", "s\n b\nc/d e/"),
        ] {
            let read = language.put_in_by(script);
            assert_eq!(read.text, put_in, "{script}");
            assert!(read.is_understood, "{script}");
        }
    }

    #[test]
    fn awk_distinguishes_keywords_before_patterns_from_operands_before_division() {
        for script in [
            r#"{print /"one"/, "two"}"#,
            r#"{printf /"one"/, "two"}"#,
            r#"function f() {return /"one"/} BEGIN {print "two"}"#,
            r#"{if (x in /"one"/) print "two"}"#,
            r#"{print blueprint / 2, "two", 4 / 2}"#,
            r#"{print _print / 2, "two", 4 / 2}"#,
            r#"{print 4 / 2, "two", 4 / 2}"#,
        ] {
            let read = Language::Awk.put_in_by(script);
            assert_eq!(read.text, "two\n", "{script}");
            assert!(read.is_understood, "{script}");
        }
    }

    #[test]
    fn awk_reads_past_a_slash_in_brackets_but_warns_when_it_is_unescaped() {
        for script in [
            r#"/[/"]/ {print "two"}"#,
            r#"/[]/"]/ {print "two"}"#,
            r#"/[^]/"]/ {print "two"}"#,
            r#"/[[:alpha:]/"]/ {print "two"}"#,
            r#"/[^/]*$/ {print "two"}"#,
        ] {
            let read = Language::Awk.put_in_by(script);
            assert_eq!(read.text, "two\n", "{script}");
            assert!(!read.is_understood, "{script}");
        }
        let read = Language::Awk.put_in_by(r#"/[\/"]/ {print "two"}"#);
        assert_eq!(read.text, "two\n");
        assert!(read.is_understood);
    }

    #[test]
    fn what_cannot_be_told_from_the_script_alone_is_said_to_be_not_understood() {
        for (language, script) in [
            (Language::Sed, "s/a/\\x2fb/"),
            (Language::Sed, "s/a/\\o057b/"),
            (Language::Sed, "1r other"),
            (Language::Awk, "{print \"\\057b\"}"),
            (Language::Awk, r#"{print "unpaired}"#),
            (Language::Awk, r#"/unpaired {print "text"}"#),
            (Language::Awk, "/one\ntwo/"),
            (Language::Awk, "/one\\\ntwo/"),
            (Language::Perl, "s/a/\\x{2f}b/"),
        ] {
            assert!(!language.put_in_by(script).is_understood, "{script}");
        }
    }
}
