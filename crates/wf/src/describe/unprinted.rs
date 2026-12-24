use std::collections::BTreeMap;

use serde::Serialize;

use super::first_sentence;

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
const SECRET_FOLDERS: [&str; 2] = ["credentials", "secrets"];
const IN_A_SECRETS_NAME: [&str; 5] = ["CREDENTIAL", "PASS", "PWD", "SECRET", "TOKEN"];
const WORDS_OF_A_SECRETS_NAME: [&str; 8] = [
    "auth", "cookie", "cred", "creds", "otp", "pin", "private", "webhook",
];
const WORKING_FOLDER: [&str; 2] = ["PWD", "OLDPWD"];
const SWITCHES: [&str; 6] = ["false", "no", "off", "on", "true", "yes"];
const ENV_FILE: &str = ".env";
const FILE_SCHEMES: [&str; 2] = ["file", "fileb"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Printable(String);

impl Printable {
    pub fn of_wf(said: &'static str) -> Printable {
        Printable(said.to_owned())
    }

    pub fn name_of_a_variable(name: &str) -> Printable {
        Printable(name.to_owned())
    }
}

impl std::ops::Deref for Printable {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for Printable {
    fn as_ref(&self) -> &str {
        self
    }
}

impl std::fmt::Display for Printable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Said {
    Setting,
    Prose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LookedFor {
    Anywhere,
    AsAWord,
    AsAWordOfASetting,
}

struct Hidden {
    name: String,
    value: String,
    looked_for: LookedFor,
}

pub struct Unprinted {
    longest_first: Vec<Hidden>,
}

impl Unprinted {
    pub fn new(env: BTreeMap<String, String>) -> Unprinted {
        let mut longest_first: Vec<Hidden> = env
            .into_iter()
            .filter_map(|(name, value)| {
                Some(Hidden {
                    looked_for: where_to_look(&name, &value)?,
                    name,
                    value,
                })
            })
            .collect();
        longest_first.sort_by_key(|hidden| std::cmp::Reverse(hidden.value.len()));
        Unprinted { longest_first }
    }

    pub fn setting(&self, said: &str) -> Printable {
        Printable(self.without_secrets(said, Said::Setting))
    }

    pub fn prose(&self, said: &str) -> Printable {
        Printable(self.without_secrets(said, Said::Prose))
    }

    pub fn first_sentence(&self, said: &str) -> Printable {
        Printable(first_sentence(&self.prose(said)))
    }

    pub fn command(&self, words: &[String]) -> Printable {
        let shown: Vec<String> = words
            .iter()
            .map(|word| {
                let named = self.without_secrets(word, Said::Setting);
                if named == *word {
                    lane::shell_join(std::slice::from_ref(word))
                } else if named.contains(char::is_whitespace) {
                    format!("\"{named}\"")
                } else {
                    named
                }
            })
            .collect();
        Printable(shown.join(" "))
    }

    fn without_secrets(&self, said: &str, how: Said) -> String {
        self.without_values(said, how)
            .split_inclusive(ends_a_path)
            .map(|piece| {
                let path = piece
                    .trim_end_matches(|c| ends_a_path(c) || matches!(c, '.' | ':' | '!' | '?'));
                match without_secret_place(path, how) {
                    Some(named) => format!("{named}{}", &piece[path.len()..]),
                    None => piece.to_owned(),
                }
            })
            .collect()
    }

    fn without_values(&self, said: &str, how: Said) -> String {
        let mut named = String::new();
        let mut at = 0;
        while let Some(next) = said[at..].chars().next() {
            let (before, rest) = said.split_at(at);
            let found = self
                .longest_first
                .iter()
                .find(|hidden| hidden.starts(before, rest, how));
            match found {
                Some(hidden) => {
                    named.push('$');
                    named.push_str(&hidden.name);
                    at += hidden.value.len();
                }
                None => {
                    named.push(next);
                    at += next.len_utf8();
                }
            }
        }
        named
    }
}

impl Hidden {
    fn starts(&self, before: &str, rest: &str, how: Said) -> bool {
        let Some(after) = rest.strip_prefix(self.value.as_str()) else {
            return false;
        };
        match self.looked_for {
            LookedFor::Anywhere => true,
            LookedFor::AsAWord => stands_alone(before, &self.value, after),
            LookedFor::AsAWordOfASetting => {
                how == Said::Setting && stands_alone(before, &self.value, after)
            }
        }
    }
}

pub fn names_a_secret(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    !WORKING_FOLDER.contains(&name)
        && (secrets::names_a_secret(&upper)
            || IN_A_SECRETS_NAME.iter().any(|part| upper.contains(part))
            || has_a_word_of(name, &SECRET_WORDS)
            || has_a_word_of(name, &WORDS_OF_A_SECRETS_NAME))
}

fn where_to_look(name: &str, value: &str) -> Option<LookedFor> {
    let secret = names_a_secret(name);
    let tells_nothing =
        value.chars().count() < 2 || SWITCHES.contains(&value.to_ascii_lowercase().as_str());
    if tells_nothing {
        None
    } else if value.len() >= SHORTEST_TELLING_VALUE
        || value.starts_with('/')
        || (secret && value.len() >= SHORTEST_SECRET)
    {
        Some(LookedFor::Anywhere)
    } else if secret {
        Some(LookedFor::AsAWord)
    } else {
        Some(LookedFor::AsAWordOfASetting)
    }
}

fn stands_alone(before: &str, value: &str, after: &str) -> bool {
    let joined = |left: &str, right: &str| {
        left.chars().next_back().is_some_and(char::is_alphanumeric)
            && right.chars().next().is_some_and(char::is_alphanumeric)
    };
    let dashes = before.trim_end_matches('-');
    let names_a_flag = dashes.len() < before.len()
        && dashes
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '('));
    !joined(before, value) && !joined(value, after) && !names_a_flag
}

fn has_a_word_of(said: &str, words: &[&str]) -> bool {
    said.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| words.contains(&word.to_ascii_lowercase().as_str()))
}

fn ends_a_path(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '=' | '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '<' | '>'
        )
}

fn without_secret_place(piece: &str, how: Said) -> Option<String> {
    let Some((scheme, after)) = piece.split_once("://") else {
        let is_a_path = how == Said::Setting || is_plainly_a_path(piece);
        return is_a_path.then(|| secret_file(piece)).flatten();
    };
    let is_a_file = scheme
        .rsplit(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .is_some_and(|scheme| FILE_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str()));
    if is_a_file {
        return secret_file(after).map(|file| format!("{scheme}://{file}"));
    }
    let (host, rest) = after.split_at(after.find('/').unwrap_or(after.len()));
    let (path, query) = rest.split_at(rest.find(['?', '#']).unwrap_or(rest.len()));
    let without_user = host
        .rsplit_once('@')
        .filter(|(user, _)| *user != "git")
        .map(|(_, host)| format!("<credentials>@{host}"));
    let file = secret_file(path).map(|file| format!("/{file}"));
    (without_user.is_some() || file.is_some()).then(|| {
        format!(
            "{scheme}://{}{}{query}",
            without_user.as_deref().unwrap_or(host),
            file.as_deref().unwrap_or(path)
        )
    })
}

fn is_plainly_a_path(piece: &str) -> bool {
    let in_a_secret_folder = piece.rsplit_once('/').is_some_and(|(folders, _)| {
        folders
            .split('/')
            .any(|folder| SECRET_FOLDERS.contains(&folder.to_ascii_lowercase().as_str()))
    });
    piece.starts_with(['/', '~', '$'])
        || piece.contains('.')
        || in_a_secret_folder
        || ends_in_a_file_name(piece)
}

fn ends_in_a_file_name(piece: &str) -> bool {
    piece
        .trim_end_matches('/')
        .rsplit_once('/')
        .is_some_and(|(_, last)| {
            is_only_wildcards(last)
                || last.contains(|c: char| matches!(c, '-' | '_') || c.is_ascii_digit())
        })
}

fn is_only_wildcards(part: &str) -> bool {
    part.chars().all(|c| matches!(c, '*' | '?'))
}

fn secret_file(path: &str) -> Option<String> {
    let path = path.trim_end_matches('/');
    let (_, file) = path.rsplit_once('/')?;
    let holds_secrets = file.starts_with(ENV_FILE)
        || file.ends_with(ENV_FILE)
        || has_a_word_of(path, &SECRET_WORDS);
    holds_secrets.then(|| format!("<path of {}>", from_its_last_name(path)))
}

fn from_its_last_name(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    let named = parts
        .iter()
        .rposition(|part| !is_only_wildcards(part))
        .unwrap_or_default();
    parts[named..].join("/")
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
            ("DB_PASS", "hunter2"),
            ("DOOR_PIN", "407"),
            ("STAGE", "prod"),
            ("TOOL_SCOPES", "1"),
            ("TOOL_REVIEWS", "on"),
            ("GREETING", "good morning"),
        ]);
        for (command, shown) in [
            (&["/srv/made-up/bin/tool", "run"][..], "$TOOL_BIN run"),
            (&["/srv/made-up/other"], "$HOME/other"),
            (&["send", "--as=abcd"], "send --as=$API_TOKEN"),
            (&["psql", "--password=hunter2"], "psql --password=$DB_PASS"),
            (&["mysql", "-phunter2"], "mysql -p$DB_PASS"),
            (&["open", "407", "4075"], "open $DOOR_PIN 4075"),
            (&["send", "prod", "--to=prod"], "send $STAGE --to=$STAGE"),
            (&["send", "app-prod:latest"], "send app-$STAGE:latest"),
            (&["send", "--prod", "products"], "send --prod products"),
            (&["sh", "-c", "say good morning"], "sh -c \"say $GREETING\""),
            (&["sh", "-c", "exit 1"], "sh -c 'exit 1'"),
            (&["send", "--color=on"], "send --color=on"),
        ] {
            assert_eq!(&*unprinted.command(&words(command)), shown);
        }
    }

    #[test]
    fn a_short_value_is_looked_for_in_prose_only_when_its_variable_names_a_secret() {
        let unprinted = unprinted(&[
            ("PROFILE", "test"),
            ("DOOR_PIN", "407"),
            ("SENDS_AS", "made-up-value"),
        ]);
        assert_eq!(
            &*unprinted.prose("Run a test as made-up-value at door 407."),
            "Run a test as $SENDS_AS at door $DOOR_PIN."
        );
        assert_eq!(&*unprinted.setting("test"), "$PROFILE");
    }

    #[test]
    fn a_variable_is_a_secrets_by_more_names_than_the_four_endings() {
        for name in [
            "API_TOKEN",
            "APIKEY",
            "SMTP_PASS",
            "SSHPASS",
            "DB_PASSPHRASE",
            "DB_PWD",
            "API_CREDENTIALS",
            "aws_secret_access_key_id",
            "SESSION_COOKIE",
            "BASIC_AUTH",
        ] {
            assert!(super::names_a_secret(name), "{name}");
        }
        for name in ["PATH", "PWD", "OLDPWD", "KEYBOARD", "PROFILE", "LANG"] {
            assert!(!super::names_a_secret(name), "{name}");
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
            ("Reads ~/.ssh/id_ed25519.", "Reads <path of id_ed25519>."),
            ("conf/api-token.txt", "<path of api-token.txt>"),
            ("deploy/secrets/prod", "<path of prod>"),
            ("keys/id_rsa", "<path of id_rsa>"),
            ("Deploys with keys/id_rsa", "Deploys with <path of id_rsa>"),
            (
                "Sign with config/deploy-key.",
                "Sign with <path of deploy-key>.",
            ),
            ("conf/api-token", "<path of api-token>"),
            ("keys/prod2/", "<path of prod2>"),
            ("secrets/**", "<path of secrets/**>"),
            ("src/keys/**", "<path of keys/**>"),
            ("/srv/keys/acme/*/*", "<path of acme/*/*>"),
            ("src/keys/*.pem", "<path of *.pem>"),
            ("/usr/bin/env python", "/usr/bin/env python"),
            ("src/tokenizer.rs", "src/tokenizer.rs"),
            ("file:///run/secrets/db.json", "file://<path of db.json>"),
            ("file://secrets/db.json", "file://<path of db.json>"),
            ("fileb://conf/signing.key", "fileb://<path of signing.key>"),
            ("file:///srv/app/db.json", "file:///srv/app/db.json"),
            (
                "s3://bucket/secrets/db.json",
                "s3://bucket/<path of db.json>",
            ),
            (
                "https://me:pass@example.com/repo.git",
                "https://<credentials>@example.com/repo.git",
            ),
            (
                "https://me:pass@example.com/secrets/a.json?raw",
                "https://<credentials>@example.com/<path of a.json>?raw",
            ),
            ("ssh://git@example.com/repo", "ssh://git@example.com/repo"),
        ] {
            assert_eq!(&*unprinted.setting(said), shown);
            assert_eq!(&*unprinted.prose(said), shown);
        }
    }

    #[test]
    fn words_with_a_slash_between_them_are_no_path_in_prose() {
        let unprinted = unprinted(&[]);
        for said in [
            "Set a key/value pair.",
            "Set a key/value.",
            "Count keys/values, or tokens/second",
            "Ask for the username/password",
        ] {
            assert_eq!(&*unprinted.prose(said), said);
        }
    }
}
