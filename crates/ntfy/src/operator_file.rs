use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::Deserialize;
use wf::{Hours, NewsKind, QuietHours};

const NTFY_FILE: &str = "wf/ntfy.toml";
const TOKENS_BEGIN_WITH: &str = "tk_";
const LONGEST_TOPIC: usize = 64;
const HIDDEN: &str = "(hidden)";
pub const EXAMPLE: &str =
    "server = \"https://ntfy.example.org\"\ntopic = \"my-factory\"\ntoken_file = \"ntfy-token\"\n";
pub const QUIET_EXAMPLE: &str =
    "quiet_hours = \"23:00-08:00\"\nring_anyway = [\"branch_broken\", \"run_ended\"]\n";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    server: String,
    topic: String,
    token_file: Option<String>,
    quiet_hours: Option<String>,
    ring_anyway: Option<Vec<String>>,
}

impl Written {
    fn read(text: &str) -> anyhow::Result<Written> {
        toml::from_str(text).map_err(|error| {
            anyhow::anyhow!(
                "{}. It holds a server, a topic, the token_file, quiet_hours and ring_anyway",
                error.message()
            )
        })
    }

    fn quiet(&self) -> anyhow::Result<Option<QuietHours>> {
        let Some(hours) = &self.quiet_hours else {
            if self.ring_anyway.is_some() {
                bail!(
                    "ring_anyway names what rings in the quiet hours, and there are none: add quiet_hours, such as \"23:00-08:00\""
                );
            }
            return Ok(None);
        };
        let hours: Hours = hours
            .parse()
            .map_err(|why| anyhow::anyhow!("quiet_hours: {why}"))?;
        let mut quiet = QuietHours::new(hours);
        if let Some(named) = &self.ring_anyway {
            quiet.ring_anyway = named
                .iter()
                .map(|name| kind_named(name))
                .collect::<anyhow::Result<BTreeSet<NewsKind>>>()?;
        }
        Ok(Some(quiet))
    }
}

fn kind_named(name: &str) -> anyhow::Result<NewsKind> {
    NewsKind::named(name).with_context(|| {
        let known: Vec<&str> = NewsKind::ALL.iter().map(|kind| kind.name()).collect();
        format!(
            "ring_anyway names {name:?}, which is no kind of news: use any of {}",
            known.join(", ")
        )
    })
}

pub fn quiet_hours(file: &Path) -> Option<QuietHours> {
    let text = std::fs::read_to_string(file).ok()?;
    match Written::read(&text).and_then(|written| written.quiet()) {
        Ok(quiet) => quiet,
        Err(why) => {
            tracing::debug!(name: "ntfy.quiet_hours_unread", why = %format!("{why:#}"), "ntfy.quiet_hours_unread: nothing is held, and the send that follows is refused for the same reason");
            None
        }
    }
}

pub struct Token(String);

impl Token {
    fn read(path: &Path) -> anyhow::Result<Token> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read the access token from {}", path.display()))?;
        let token = text.trim();
        let may_stand_in_a_header = |byte: u8| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=')
        };
        if token.is_empty() || !token.bytes().all(may_stand_in_a_header) {
            bail!(
                "{} holds no access token: write the token there on one line and nothing else",
                path.display()
            );
        }
        Ok(Token(token.to_owned()))
    }

    pub fn authorization(&self) -> String {
        format!("Authorization: Bearer {}", self.0)
    }

    pub fn hide_in(&self, text: &str) -> String {
        text.replace(&self.0, HIDDEN)
    }
}

pub struct Destination {
    pub server: String,
    pub topic: String,
    pub token: Option<Token>,
}

pub fn path() -> PathBuf {
    jobs::config_dir().join(NTFY_FILE)
}

impl Destination {
    pub fn read(file: &Path) -> anyhow::Result<Option<Destination>> {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", file.display()));
            }
        };
        Destination::parse(&text, file)
            .with_context(|| format!("{} cannot be used", file.display()))
            .map(Some)
    }

    fn parse(text: &str, file: &Path) -> anyhow::Result<Destination> {
        let written = Written::read(text)?;
        written.quiet()?;
        let token = match &written.token_file {
            Some(named) => Some(Token::read(&token_path(named, file)?)?),
            None => None,
        };
        Ok(Destination {
            server: checked_server(&written.server)?,
            topic: checked_topic(written.topic)?,
            token,
        })
    }
}

fn checked_server(server: &str) -> anyhow::Result<String> {
    let after_the_scheme = server
        .strip_prefix("https://")
        .or_else(|| server.strip_prefix("http://"))
        .context("server is not an address that begins with https:// or http://")?;
    if after_the_scheme.contains(['@', '?', '#']) {
        bail!(
            "server holds more than an address: leave out a name, a password and a query, and put the access token in the file token_file names"
        );
    }
    if after_the_scheme.is_empty() || !after_the_scheme.bytes().all(|byte| byte.is_ascii_graphic())
    {
        bail!("server is not an address such as https://ntfy.example.org");
    }
    Ok(server.trim_end_matches('/').to_owned())
}

fn checked_topic(topic: String) -> anyhow::Result<String> {
    let fits = (1..=LONGEST_TOPIC).contains(&topic.len())
        && topic
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    if !fits {
        bail!("topic is not a name ntfy takes: use 1 to {LONGEST_TOPIC} of a-z, A-Z, 0-9, - and _");
    }
    Ok(topic)
}

fn token_path(named: &str, file: &Path) -> anyhow::Result<PathBuf> {
    if named.starts_with(TOKENS_BEGIN_WITH) {
        bail!(
            "token_file holds an access token: write the token to a file of its own and give that file's path"
        );
    }
    if let Some(below_home) = named.strip_prefix("~/") {
        let home =
            std::env::var_os("HOME").context("token_file begins with ~/ and HOME is not set")?;
        return Ok(PathBuf::from(home).join(below_home));
    }
    Ok(file.parent().unwrap_or(Path::new("")).join(named))
}
