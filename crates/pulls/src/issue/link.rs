use std::str::FromStr;

use serde::{Deserialize, Deserializer};
use wf::IssueRef;

const TAKES: &str = "give an issue's number, such as 42, or its link, such as https://github.com/OWNER/REPO/issues/42";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub host: String,
    pub owner: String,
    pub name: String,
    pub number: u64,
    is_a_pull_request: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Number(u64),
    Link(Link),
}

impl Link {
    pub fn repository(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    pub fn issue(&self) -> IssueRef {
        IssueRef {
            repo: self.repository(),
            number: self.number,
        }
    }

    pub fn key(&self) -> String {
        format!("{}#{}", self.repository(), self.number)
    }

    pub fn url(&self) -> String {
        let kind = match self.is_a_pull_request {
            true => "pull",
            false => "issues",
        };
        format!(
            "https://{}/{}/{kind}/{}",
            self.host,
            self.repository(),
            self.number
        )
    }

    pub fn name_of(&self, number: u64, url: &str) -> String {
        match url.parse::<Link>() {
            Ok(other) if other.repository() != self.repository() => other.key(),
            _ => format!("#{number}"),
        }
    }
}

fn number(text: &str) -> Option<u64> {
    text.parse().ok().filter(|number| *number > 0)
}

impl FromStr for Link {
    type Err = String;

    fn from_str(text: &str) -> Result<Link, String> {
        let refused = || format!("{text:?} is no link to an issue: {TAKES}");
        let (scheme, rest) = text.trim().split_once("://").ok_or_else(refused)?;
        let path = rest.split(['?', '#']).next().unwrap_or_default();
        let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
        match parts.as_slice() {
            [host, owner, name, kind @ ("issues" | "pull"), of, ..]
                if matches!(scheme, "https" | "http")
                    && [host, owner, name].iter().all(|part| !part.is_empty()) =>
            {
                Ok(Link {
                    host: (*host).to_owned(),
                    owner: (*owner).to_owned(),
                    name: (*name).to_owned(),
                    number: number(of).ok_or_else(refused)?,
                    is_a_pull_request: *kind == "pull",
                })
            }
            _ => Err(refused()),
        }
    }
}

impl Asked {
    pub fn number(&self) -> u64 {
        match self {
            Asked::Number(number) => *number,
            Asked::Link(link) => link.number,
        }
    }
}

impl FromStr for Asked {
    type Err = String;

    fn from_str(text: &str) -> Result<Asked, String> {
        let text = text.trim();
        match number(text.strip_prefix('#').unwrap_or(text)) {
            Some(number) => Ok(Asked::Number(number)),
            None => text.parse().map(Asked::Link),
        }
    }
}

impl<'de> Deserialize<'de> for Asked {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Asked, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Given {
            Number(u64),
            Text(String),
        }
        let text = match Given::deserialize(deserializer) {
            Ok(Given::Number(number)) => number.to_string(),
            Ok(Given::Text(text)) => text,
            Err(_) => return Err(serde::de::Error::custom(TAKES)),
        };
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::{Asked, Link};

    #[test]
    fn an_issue_is_named_by_its_number_or_any_link_to_it() {
        let asked = |text: &str| text.parse::<Asked>();
        assert_eq!(asked("42"), Ok(Asked::Number(42)));
        assert_eq!(asked(" #42 "), Ok(Asked::Number(42)));
        for link in [
            "https://github.com/o/r/issues/42",
            "http://github.com/o/r/issues/42/",
            "https://github.com/o/r/issues/42#issuecomment-7",
            "https://github.com/o/r/pull/42/files?w=1",
        ] {
            let read: Link = link.parse().unwrap_or_else(|why| panic!("{why}"));
            assert_eq!(
                (read.host.as_str(), read.key().as_str()),
                ("github.com", "o/r#42")
            );
        }
        for refused in [
            "",
            "0",
            "lamp",
            "o/r#42",
            "https://github.com/o/r",
            "https://github.com/o/r/issues/new",
            "https://github.com//r/issues/42",
            "ssh://github.com/o/r/issues/42",
        ] {
            let why = asked(refused).err().unwrap_or_default();
            assert!(why.contains("give an issue's number"), "{refused}: {why}");
        }
    }
}
