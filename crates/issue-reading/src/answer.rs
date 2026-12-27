use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::voice::Voice;

pub const NOT_COMPLETE: &str = "gh's answer is not a complete issue";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub author: Option<String>,
    pub association: Option<String>,
    pub created_at: Option<Timestamp>,
    pub edited: Option<bool>,
    pub body: String,
    pub voice: Option<Voice>,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedIssue {
    pub id: String,
    pub number: u64,
    pub state: String,
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedIssues {
    pub nodes: Vec<LinkedIssue>,
    pub total_count: usize,
}

impl LinkedIssues {
    pub fn cut(&self) -> Option<(usize, usize)> {
        let listed = self.nodes.len();
        (listed < self.total_count).then_some((listed, self.total_count))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part<T> {
    Read(T),
    Unread(String),
}

impl<T> Part<T> {
    pub fn read(&self) -> Option<&T> {
        match self {
            Part::Read(read) => Some(read),
            Part::Unread(_) => None,
        }
    }

    fn missing() -> Part<T> {
        Part::Unread(String::from("missing field"))
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Part<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Part<T>, D::Error> {
        let given = Value::deserialize(deserializer)?;
        Ok(match serde_path_to_error::deserialize(given) {
            Ok(read) => Part::Read(read),
            Err(error) => Part::Unread(error.to_string()),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub id: String,
    pub comment: Comment,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub id: String,
    #[serde(deserialize_with = "author_login")]
    pub author: Option<String>,
    pub number: u64,
    pub title: String,
    pub body: String,
    pub state: String,
    pub url: String,
    #[serde(deserialize_with = "names")]
    pub labels: Vec<String>,
    #[serde(default = "Part::missing")]
    pub parent: Part<Option<LinkedIssue>>,
    #[serde(default = "Part::missing")]
    pub sub_issues: Part<LinkedIssues>,
    #[serde(default = "Part::missing")]
    pub blocked_by: Part<LinkedIssues>,
    #[serde(default = "Part::missing")]
    pub blocking: Part<LinkedIssues>,
    pub comments: Vec<Said>,
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

fn names<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let labels: Vec<Label> = Vec::deserialize(deserializer)?;
    Ok(labels.into_iter().map(|label| label.name).collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawComment {
    id: String,
    #[serde(deserialize_with = "author_login")]
    author: Option<String>,
    author_association: String,
    created_at: Timestamp,
    includes_created_edit: bool,
    body: String,
    url: String,
}

#[derive(Deserialize)]
struct RawAuthor {
    login: String,
}

fn author_login<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<RawAuthor>::deserialize(deserializer)?.map(|author| author.login))
}

impl<'de> Deserialize<'de> for Said {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Said, D::Error> {
        RawComment::deserialize(deserializer).map(Said::from)
    }
}

impl From<RawComment> for Said {
    fn from(raw: RawComment) -> Said {
        Said {
            id: raw.id,
            comment: Comment {
                author: raw.author,
                voice: None,
                association: Some(raw.author_association),
                created_at: Some(raw.created_at),
                edited: Some(raw.includes_created_edit),
                body: raw.body,
                url: raw.url,
            },
        }
    }
}

impl Answer {
    pub(crate) fn ids(&self) -> Vec<&str> {
        let linked = [&self.sub_issues, &self.blocked_by, &self.blocking];
        std::iter::once(&self.id)
            .chain(self.parent.read().into_iter().flatten().map(|it| &it.id))
            .chain(
                linked
                    .into_iter()
                    .filter_map(Part::read)
                    .flat_map(|list| &list.nodes)
                    .map(|issue| &issue.id),
            )
            .chain(self.comments.iter().map(|said| &said.id))
            .map(String::as_str)
            .collect()
    }
}

pub fn parse<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    if text.trim().is_empty() {
        return Err("the text is empty".to_owned());
    }
    let mut json = serde_json::Deserializer::from_str(text);
    let parsed = serde_path_to_error::deserialize(&mut json).map_err(
        |error: serde_path_to_error::Error<serde_json::Error>| {
            if error.inner().is_eof() {
                format!("the text is cut short: {error}")
            } else {
                error.to_string()
            }
        },
    )?;
    json.end().map_err(|error| error.to_string())?;
    Ok(parsed)
}
