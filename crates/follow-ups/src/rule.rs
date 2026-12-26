use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

const MOST_WORDS: usize = 40;
const ENDS_OF_HOST_NAMES: [&str; 9] = [
    "com",
    "org",
    "net",
    "edu",
    "gov",
    "lan",
    "local",
    "internal",
    "localhost",
];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Rule(String);

impl TryFrom<String> for Rule {
    type Error = String;

    fn try_from(text: String) -> Result<Rule, String> {
        text.parse()
    }
}

impl From<Rule> for String {
    fn from(rule: Rule) -> String {
        rule.0
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        to.write_str(&self.0)
    }
}

impl FromStr for Rule {
    type Err = String;

    fn from_str(text: &str) -> Result<Rule, String> {
        let words: Vec<&str> = text.split_whitespace().collect();
        if words.is_empty() {
            return Err(String::from("give the rule as one sentence"));
        }
        if words.len() > MOST_WORDS {
            return Err(format!(
                "a rule is one sentence of at most {MOST_WORDS} words, and this has {}",
                words.len()
            ));
        }
        for word in &words {
            if is_a_path(word) {
                return Err(format!(
                    "{word} reads as a path: say the rule without it, and without any slash, so that it holds in the next session too"
                ));
            }
            if is_an_address(word) {
                return Err(format!(
                    "{word} reads as an address: say the rule without it, so that it holds in the next session too"
                ));
            }
        }
        Ok(Rule(words.join(" ")))
    }
}

fn bare(word: &str) -> &str {
    word.trim_matches(|letter: char| !letter.is_alphanumeric() && letter != '~' && letter != ':')
        .trim_end_matches(':')
}

fn is_a_path(word: &str) -> bool {
    let is_a_home = |home: &str| !home.starts_with(|first: char| first.is_ascii_digit());
    word.contains(['/', '\\']) || bare(word).strip_prefix('~').is_some_and(is_a_home)
}

fn is_an_address(word: &str) -> bool {
    let word = bare(word);
    let is_a_mail_address = word
        .split_once('@')
        .is_some_and(|(before, after)| !before.is_empty() && !after.is_empty());
    let host = match word.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => host,
        _ => word,
    };
    let has_a_port = host.len() < word.len() && host.contains(char::is_alphabetic);
    let is_a_host = host.rsplit_once('.').is_some_and(|(before, end)| {
        !before.is_empty() && ENDS_OF_HOST_NAMES.contains(&end.to_lowercase().as_str())
    });
    is_a_mail_address
        || has_a_port
        || is_a_host
        || word.parse::<SocketAddr>().is_ok()
        || word.parse::<IpAddr>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::Rule;

    #[test]
    fn a_path_or_an_address_is_refused_and_plain_words_are_not() {
        for held in [
            "/etc/hosts",
            "(~/notes)",
            "~ann",
            "src/main.rs",
            "crates/one",
            r"C:\Users",
            "\"./run\"",
            "ann@mail.example,",
            "https://a.example/x",
            "www.a.example.com.",
            "den.lan",
            "localhost:3000",
            "192.0.2.7",
            "192.0.2.7:80",
            "[2001:db8::1]",
            "2001:db8::1",
        ] {
            let refused = format!("Look at {held} first").parse::<Rule>().unwrap_err();
            assert!(refused.contains("path") || refused.contains("address"));
        }
        for rule in [
            "Run the tests before you say it is done.",
            "Never edit Cargo.lock by hand: let cargo do it.",
            "Wait ~5 minutes, e.g. until 12:30, for version 1.2.3.",
            "Ask @reviewer first; do both - or neither.",
        ] {
            assert_eq!(rule.parse::<Rule>().unwrap().to_string(), rule);
        }
    }

    #[test]
    fn a_rule_is_one_line_of_few_words() {
        let spaced: Rule = " Run  the\ntests ".parse().unwrap();
        assert_eq!(spaced.to_string(), "Run the tests");
        assert!(" \n".parse::<Rule>().is_err());
        assert!("word ".repeat(41).parse::<Rule>().is_err());
    }
}
