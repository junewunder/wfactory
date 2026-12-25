use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde_json::{Value, json};
use wf::Message;

use crate::curl::{self, Answered};
use crate::operator_file::{self, Destination, Token};

const LONGEST_TEXT_BYTES: usize = 3000;
const LONGEST_QUOTE_BYTES: usize = 500;

pub struct Sender {
    file: PathBuf,
    curl: PathBuf,
}

pub struct Accepted {
    pub server: String,
    pub answer: Value,
}

impl Sender {
    pub fn of_the_operator() -> Sender {
        Sender {
            file: operator_file::path(),
            curl: PathBuf::from("curl"),
        }
    }

    #[cfg(test)]
    pub fn with(file: PathBuf, curl: PathBuf) -> Sender {
        Sender { file, curl }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    pub fn send(&self, message: &Message) -> Result<(), String> {
        let kind = message.kind.name().replace('_', " ");
        let title = format!("{}: {kind}", message.factory);
        match self.publish(&title, &text_of(message)) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => {
                tracing::debug!(name: "ntfy.no_file", file = %self.file.display(), "ntfy.no_file: nothing was sent");
                Ok(())
            }
            Err(why) => Err(format!("{why:#}")),
        }
    }

    pub fn publish(&self, title: &str, text: &str) -> anyhow::Result<Option<Accepted>> {
        let Some(to) = Destination::read(&self.file)? else {
            return Ok(None);
        };
        let body = json!({
            "topic": to.topic,
            "title": title,
            "message": cut(text, LONGEST_TEXT_BYTES),
        })
        .to_string();
        let authorization = to.token.as_ref().map(Token::authorization);
        let without_the_token = |text: &str| match &to.token {
            Some(token) => token.hide_in(text),
            None => text.to_owned(),
        };
        let answered = curl::post_json(
            &self.curl,
            &format!("{}/", to.server),
            authorization.as_deref(),
            &body,
        )
        .map_err(|why| anyhow::anyhow!("{}", without_the_token(&format!("{why:#}"))))
        .with_context(|| format!("{} was not reached", to.server))?;
        let answered = Answered {
            body: without_the_token(&unescaped(&answered.body)),
            ..answered
        };
        let answer = serde_json::from_str::<Value>(&answered.body).ok();
        let words = answer
            .as_ref()
            .and_then(|answer| answer["error"].as_str())
            .unwrap_or(&answered.body);
        let words = cut(words, LONGEST_QUOTE_BYTES);
        let status = &answered.status;
        if !answered.is_success() {
            bail!("{} refused the message with {status}: {words}", to.server);
        }
        match answer.filter(|answer| answer["id"].is_string()) {
            Some(answer) => Ok(Some(Accepted {
                server: to.server,
                answer,
            })),
            None => bail!(
                "{} answered {status} and not as an ntfy server does, so the message may have reached nobody: {words}",
                to.server
            ),
        }
    }
}

fn unescaped(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .map_or_else(|_| body.to_owned(), |answer| answer.to_string())
}

fn text_of(message: &Message) -> String {
    let options = message
        .options
        .iter()
        .map(|option| format!("\n- {}", option.label));
    let held = message.held.iter().map(|line| format!("\n- {line}"));
    std::iter::once(message.line.clone())
        .chain(options)
        .chain(held)
        .collect()
}

fn cut(text: &str, longest: usize) -> String {
    if text.len() <= longest {
        return text.to_owned();
    }
    format!("{}…", &text[..text.floor_char_boundary(longest)])
}
