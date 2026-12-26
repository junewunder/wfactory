use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

const MOST_WORDS: usize = 40;
const ENDS_OF_FILE_NAMES: &[&str] = &[
    "bak", "bash", "bat", "bib", "cfg", "cjs", "conf", "cpp", "css", "csv", "dart", "db",
    "desktop", "diff", "dll", "docx", "env", "ex", "exe", "exs", "fish", "gif", "go", "gradle",
    "gz", "hpp", "hs", "htm", "html", "ini", "ipynb", "java", "jpeg", "jpg", "js", "json", "jsonc",
    "jsonl", "jsx", "kt", "lock", "log", "lua", "mdx", "mjs", "nix", "patch", "pdf", "php", "pid",
    "png", "proto", "rb", "scss", "service", "snap", "sock", "socket", "sql", "sqlite", "svelte",
    "svg", "swift", "tar", "tex", "tgz", "timer", "tmp", "toml", "ts", "tsv", "tsx", "txt", "vim",
    "vue", "wasm", "webp", "xlsx", "xml", "xz", "yaml", "yml", "zig", "zsh", "zst",
];
const ENDS_OF_FILE_AND_HOST_NAMES: &[&str] = &[
    "cc", "md", "mk", "pl", "ps", "py", "rs", "sh", "so", "tf", "zip",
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
    has_a_mail_address(word)
        || has_a_port(word)
        || has_a_host_name(word)
        || has_an_ipv4_address(word)
        || has_an_ipv6_address(word)
}

fn runs_of(word: &str, belongs: fn(char) -> bool) -> impl Iterator<Item = &str> {
    word.split(move |letter| !belongs(letter))
}

fn has_a_mail_address(word: &str) -> bool {
    word.split_once('@').is_some_and(|(before, after)| {
        before.contains(char::is_alphanumeric) && after.contains(char::is_alphanumeric)
    })
}

fn has_a_port(word: &str) -> bool {
    runs_of(word, |letter| {
        letter.is_alphanumeric() || matches!(letter, '-' | '_' | '.' | ':')
    })
    .any(|run| {
        let parts: Vec<&str> = run.split(':').collect();
        parts.windows(2).any(|pair| {
            let port = runs_of(pair[1], char::is_alphanumeric).next();
            pair[0].contains(char::is_alphabetic)
                && port.is_some_and(|port| port.parse::<u16>().is_ok())
        })
    })
}

fn has_a_host_name(word: &str) -> bool {
    runs_of(word, |letter| letter.is_alphanumeric() || letter == '.')
        .flat_map(|run| run.split(".."))
        .any(|name| {
            let labels: Vec<&str> = name.split('.').filter(|label| !label.is_empty()).collect();
            let Some((end, before)) = labels.split_last() else {
                return false;
            };
            let end = end.to_lowercase();
            let is_a_file = ENDS_OF_FILE_NAMES.contains(&end.as_str())
                || (before.len() == 1 && ENDS_OF_FILE_AND_HOST_NAMES.contains(&end.as_str()));
            !before.is_empty()
                && end.chars().count() > 1
                && end.chars().all(char::is_alphabetic)
                && !is_a_file
        })
}

fn has_an_ipv4_address(word: &str) -> bool {
    runs_of(word, |letter| letter.is_ascii_digit() || letter == '.')
        .any(|run| run.trim_matches('.').parse::<Ipv4Addr>().is_ok())
}

fn has_an_ipv6_address(word: &str) -> bool {
    let is_one = |text: &str| {
        text.contains(|letter: char| letter.is_ascii_hexdigit()) && text.parse::<Ipv6Addr>().is_ok()
    };
    runs_of(word, |letter| {
        letter.is_alphanumeric() || matches!(letter, '_' | '.' | ':')
    })
    .map(|run| run.trim_matches('.'))
    .flat_map(|run| [Some(run), run.split_once(':').map(|(_, after)| after)])
    .flatten()
    .any(|run| is_one(run) || run.strip_suffix(':').is_some_and(is_one))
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
            "2001:db8::1:",
            "api.example.io",
            "app.example.dev",
            "www.example.co.uk",
            "shop.example.de",
            "nas.home.arpa",
            "bot.example.ai",
            "example.app",
            "www.example.rs",
            "API.Example.IO",
            "host=192.0.2.7",
            "192.0.2.7,192.0.2.8",
            "192.0.2.7-192.0.2.8",
            "192.0.2.7's",
            "den.lan's",
            "den.lan-hosted",
            "host=den.lan,",
            "(api.example.io)...",
            "Cargo.lock,den.lan",
            "url=nas:8080,",
            "nas:8080's",
            "to=ann@mail",
            "ip=2001:db8::1",
            "ip:2001:db8::1",
            "[2001:db8::1]:80",
            "2001:db8::1's",
            "fe80::1%eth0",
        ] {
            let refused = format!("Look at {held} first").parse::<Rule>().unwrap_err();
            assert!(refused.contains("path") || refused.contains("address"));
            assert!(refused.contains(held), "{refused}");
        }
        for rule in [
            "Run the tests before you say it is done.",
            "Never edit Cargo.lock by hand: let cargo do it.",
            "Wait ~5 minutes, e.g. until 12:30, for version 1.2.3.",
            "Ask @reviewer first; do both - or neither.",
            "Read AGENTS.md, build.rs and app.test.ts before config.toml's defaults.",
            "Prefer std::fs over a crate, i.e. no `::` globs...then use v1.2.x or 2.0.0-rc.1.",
            "Stop at 5 p.m. or after 0.5ms, whichever is first.",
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
