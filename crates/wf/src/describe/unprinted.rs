use std::collections::BTreeMap;

pub const SHORTEST_TELLING_VALUE: usize = 8;
pub const SHORTEST_SECRET: usize = 4;
const SECRET_WORDS: [&str; 16] = [
    "credential",
    "credentials",
    "gnupg",
    "key",
    "keys",
    "netrc",
    "passwd",
    "password",
    "passwords",
    "pem",
    "rsa",
    "secret",
    "secrets",
    "ssh",
    "token",
    "tokens",
];
const ENV_FILE: &str = ".env";

pub struct Unprinted {
    longest_first: Vec<(String, String)>,
}

impl Unprinted {
    pub fn new(env: BTreeMap<String, String>) -> Unprinted {
        let mut longest_first: Vec<(String, String)> = env
            .into_iter()
            .filter(|(name, value)| tells_the_variable(name, value))
            .map(|(name, value)| (value, name))
            .collect();
        longest_first.sort_by_key(|(value, _)| std::cmp::Reverse(value.len()));
        Unprinted { longest_first }
    }

    pub fn text(&self, said: &str) -> String {
        let mut named = String::new();
        let mut rest = said;
        while let Some(next) = rest.chars().next() {
            let found = self
                .longest_first
                .iter()
                .find(|(value, _)| rest.starts_with(value.as_str()));
            match found {
                Some((value, name)) => {
                    named.push('$');
                    named.push_str(name);
                    rest = &rest[value.len()..];
                }
                None => {
                    named.push(next);
                    rest = &rest[next.len_utf8()..];
                }
            }
        }
        named
            .split_inclusive(ends_a_path)
            .map(|piece| {
                let path = piece.trim_end_matches(ends_a_path);
                format!("{}{}", without_secret_place(path), &piece[path.len()..])
            })
            .collect()
    }

    pub fn command(&self, words: &[String]) -> String {
        words
            .iter()
            .map(|word| {
                let named = self.text(word);
                if named == *word {
                    lane::shell_join(std::slice::from_ref(word))
                } else if named.contains(char::is_whitespace) {
                    format!("\"{named}\"")
                } else {
                    named
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn tells_the_variable(name: &str, value: &str) -> bool {
    let long_enough = if crate::up::is_secret(name) {
        SHORTEST_SECRET
    } else {
        SHORTEST_TELLING_VALUE
    };
    value.len() >= long_enough || (value.len() > 1 && value.starts_with('/'))
}

fn ends_a_path(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '=' | '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '<' | '>'
        )
}

fn without_secret_place(piece: &str) -> String {
    if let Some((scheme, after)) = piece.split_once("://") {
        let host_ends = after.find('/').unwrap_or(after.len());
        return match after[..host_ends].rsplit_once('@') {
            Some((user, _)) if user != "git" => {
                format!("{scheme}://<credentials>{}", &after[user.len()..])
            }
            _ => piece.to_owned(),
        };
    }
    let Some((_, file)) = piece.trim_end_matches('/').rsplit_once('/') else {
        return piece.to_owned();
    };
    let holds_secrets = file.starts_with(ENV_FILE)
        || file.ends_with(ENV_FILE)
        || piece
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| SECRET_WORDS.contains(&word.to_ascii_lowercase().as_str()));
    if holds_secrets {
        format!("<path of {file}>")
    } else {
        piece.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::Unprinted;

    fn unprinted(env: &[(&str, &str)]) -> Unprinted {
        Unprinted::new(
            env.iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        )
    }

    fn words(command: &[&str]) -> Vec<String> {
        command.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn a_command_names_the_variable_its_words_hold_the_value_of() {
        let unprinted = unprinted(&[
            ("HOME", "/srv/made-up"),
            ("TOOL_BIN", "/srv/made-up/bin/tool"),
            ("API_TOKEN", "abcd"),
            ("PROFILE", "test"),
            ("GREETING", "good morning"),
        ]);
        for (command, shown) in [
            (&["/srv/made-up/bin/tool", "run"][..], "$TOOL_BIN run"),
            (&["/srv/made-up/other"], "$HOME/other"),
            (&["send", "--as=abcd"], "send --as=$API_TOKEN"),
            (&["cargo", "test"], "cargo test"),
            (&["sh", "-c", "say good morning"], "sh -c \"say $GREETING\""),
            (&["sh", "-c", "exit 1"], "sh -c 'exit 1'"),
        ] {
            assert_eq!(unprinted.command(&words(command)), shown);
        }
    }

    #[test]
    fn a_file_that_holds_secrets_is_named_without_its_path() {
        let unprinted = unprinted(&[]);
        for (said, shown) in [
            (
                "--env-file=/run/app/prod.env",
                "--env-file=<path of prod.env>",
            ),
            ("cat /run/secrets/database", "cat <path of database>"),
            ("~/.ssh/id_ed25519", "<path of id_ed25519>"),
            ("conf/api-token.txt", "<path of api-token.txt>"),
            ("/usr/bin/env python", "/usr/bin/env python"),
            ("src/tokenizer.rs", "src/tokenizer.rs"),
            (
                "https://me:pass@example.com/repo.git",
                "https://<credentials>@example.com/repo.git",
            ),
            ("ssh://git@example.com/repo", "ssh://git@example.com/repo"),
        ] {
            assert_eq!(unprinted.text(said), shown);
        }
    }
}
