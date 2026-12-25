use serde::Serialize;
use serde_json::Value;
use tracker::{Unit, UnitId};

pub(crate) struct Given<'a> {
    pub(crate) title: Option<&'a str>,
    pub(crate) body: Option<&'a str>,
    pub(crate) kind: Option<&'a str>,
    pub(crate) payload: Option<&'a Value>,
    pub(crate) labels: &'a [String],
    pub(crate) priority: Option<i64>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Filled {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) kind: Option<String>,
    pub(crate) payload: Option<Value>,
    pub(crate) labels: Vec<String>,
    pub(crate) priority: i64,
}

impl Given<'_> {
    pub(crate) fn filled_from(&self, earlier: Option<&Unit>) -> Result<Filled, MadeFromAnIssue> {
        if let Some(earlier) = earlier {
            refuse_an_issue(earlier)?;
        }
        let text = |given: Option<&str>, kept: fn(&Unit) -> &String| {
            given
                .or(earlier.map(|earlier| kept(earlier).as_str()))
                .unwrap_or_default()
                .to_owned()
        };
        let mut labels = earlier.map_or_else(Vec::new, |earlier| earlier.labels.clone());
        for label in self.labels {
            if !labels.contains(label) {
                labels.push(label.clone());
            }
        }
        Ok(Filled {
            title: text(self.title, |earlier| &earlier.title),
            body: text(self.body, |earlier| &earlier.body),
            kind: self
                .kind
                .or(earlier.map(|earlier| earlier.kind.as_str()))
                .map(str::to_owned),
            payload: self
                .payload
                .or(earlier.map(|earlier| &earlier.payload))
                .cloned(),
            labels,
            priority: self
                .priority
                .or(earlier.map(|earlier| earlier.priority))
                .unwrap_or_default(),
        })
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "unit {unit} was made from the GitHub issue {key}, and a unit like it without that key would be worked with no claim on the issue. Nothing was added. To work the issue again, see that it is open on GitHub and run: {command}"
)]
pub(crate) struct MadeFromAnIssue {
    unit: UnitId,
    key: String,
    command: String,
}

fn refuse_an_issue(earlier: &Unit) -> Result<(), MadeFromAnIssue> {
    let Some(key) = earlier
        .key
        .as_deref()
        .filter(|key| lane::issue_of_key(key).is_some())
    else {
        return Ok(());
    };
    let mut words = vec![
        String::from("tracker"),
        String::from("add"),
        format!("--key={key}"),
        format!("--kind={}", earlier.kind),
        format!("--payload={}", earlier.payload),
    ];
    if !earlier.body.is_empty() {
        words.push(format!("--body={}", earlier.body));
    }
    words.extend(earlier.labels.iter().map(|name| format!("--label={name}")));
    if earlier.priority != 0 {
        words.push(format!("--priority={}", earlier.priority));
    }
    words.push(String::from("--"));
    words.push(earlier.title.clone());
    Err(MadeFromAnIssue {
        unit: earlier.id,
        key: key.to_owned(),
        command: words
            .iter()
            .map(|word| shell_word(word))
            .collect::<Vec<_>>()
            .join(" "),
    })
}

pub(crate) fn shell_word(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_=./:".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Earlier {
    id: UnitId,
    title: String,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    key_not_copied: Option<String>,
}

impl Earlier {
    pub(crate) fn of(earlier: Unit, key_given: Option<&str>) -> Earlier {
        Earlier {
            id: earlier.id,
            title: earlier.title,
            state: earlier.state.to_string(),
            key_not_copied: earlier.key.filter(|key| key_given != Some(key.as_str())),
        }
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        let mut lines = vec![made_like(self.id, &self.title, &self.state)];
        lines.extend(self.key_not_copied.iter().map(|key| {
            format!(
                "its key {key} was not copied, because a key names one piece of work: --key gives the new unit one"
            )
        }));
        lines
    }
}

fn made_like(id: UnitId, title: &str, state: &str) -> String {
    format!("made like unit {id} {title:?} ({state})")
}

pub(crate) fn made_like_line(earlier: &Unit) -> String {
    made_like(earlier.id, &earlier.title, &earlier.state.to_string())
}

pub(crate) fn made_from_line(made: &Unit) -> String {
    format!(
        "unit {} {:?} ({}) was made like it",
        made.id, made.title, made.state
    )
}
