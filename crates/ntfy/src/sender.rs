use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use wf::{Message, MessageOption, Replies};

use crate::curl::{self, Answered};
use crate::operator_file::{self, Destination, ReplyTopic, Token};

const LONGEST_TEXT_BYTES: usize = 3000;
const LONGEST_QUOTE_BYTES: usize = 500;
const LONGEST_LABEL_BYTES: usize = 100;
const MOST_BUTTONS: usize = 3;
const ANSWERED_AT_A_TERMINAL: &str =
    "An option without a button is chosen at a terminal, with tracker answer.";
const A_MESSAGE: &str = "message";
const EVERYTHING_KEPT: &str = "all";
pub const NOTHING_KEPT: &str = "none";

pub struct Sender {
    file: PathBuf,
    curl: PathBuf,
}

#[derive(Deserialize)]
struct Heard {
    id: String,
    event: String,
    #[serde(default)]
    message: String,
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
        let sent = self.destination().and_then(|to| match to {
            Some(to) => {
                let buttons = buttons_of(&to, &message.options);
                let text = text_of(message, buttons.len());
                self.publish(&to, &title, &text, &buttons).map(drop)
            }
            None => {
                tracing::debug!(name: "ntfy.no_file", file = %self.file.display(), "ntfy.no_file: nothing was sent");
                Ok(())
            }
        });
        sent.map_err(|why| format!("{why:#}"))
    }

    pub fn replies(&self, after: Option<&str>) -> Result<Replies, String> {
        let read = self.destination().and_then(|to| match to {
            Some(to) => self.read_replies(&to, after.unwrap_or(EVERYTHING_KEPT)),
            None => Ok(Replies::default()),
        });
        read.map_err(|why| format!("{why:#}"))
    }

    pub fn destination(&self) -> anyhow::Result<Option<Destination>> {
        Destination::read(&self.file)
    }

    pub fn publish(
        &self,
        to: &Destination,
        title: &str,
        text: &str,
        buttons: &[Value],
    ) -> anyhow::Result<Value> {
        let mut body = json!({
            "topic": to.topic,
            "title": title,
            "message": cut(text, LONGEST_TEXT_BYTES),
        });
        if !buttons.is_empty() {
            body["actions"] = json!(buttons);
        }
        let answered = self.ask(to, "/", Some(&body.to_string()))?;
        let body = to.without_tokens(&unescaped(&answered.body));
        let server = &to.server;
        let (status, words) = (&answered.status, words_of(&body));
        if !answered.is_success() {
            bail!("{server} refused the message with {status}: {words}");
        }
        serde_json::from_str::<Value>(&body)
            .ok()
            .filter(|answer| answer["id"].is_string())
            .with_context(|| {
                format!("{server} answered {status} and not as an ntfy server does, so the message may have reached nobody: {words}")
            })
    }

    pub fn read_replies(&self, to: &Destination, after: &str) -> anyhow::Result<Replies> {
        let Some(ReplyTopic { topic, .. }) = &to.replies else {
            return Ok(Replies::default());
        };
        let answered = self.ask(to, &format!("/{topic}/json?poll=1&since={after}"), None)?;
        let server = &to.server;
        let status = &answered.status;
        let words = || words_of(&to.without_tokens(&unescaped(&answered.body)));
        if !answered.is_success() {
            bail!(
                "{server} refused to have {topic} read with {status}: {}",
                words()
            );
        }
        let mut replies = Replies::default();
        for line in answered.body.lines() {
            let heard = serde_json::from_str::<Heard>(line)
                .ok()
                .filter(|heard| is_message_id(&heard.id))
                .with_context(|| {
                    format!(
                        "{server} answered {status} and not as an ntfy server does when {topic} is read: {}",
                        words()
                    )
                })?;
            if heard.event == A_MESSAGE {
                replies.texts.push(heard.message);
                replies.read_up_to = Some(heard.id);
            }
        }
        Ok(replies)
    }

    fn ask(
        &self,
        to: &Destination,
        path: &str,
        json_to_post: Option<&str>,
    ) -> anyhow::Result<Answered> {
        let authorization = to.token.as_ref().map(Token::authorization);
        let url = format!("{}{path}", to.server);
        curl::request(&self.curl, &url, authorization.as_deref(), json_to_post)
            .map_err(|why| anyhow::anyhow!("{}", to.without_tokens(&format!("{why:#}"))))
            .with_context(|| format!("{} was not reached", to.server))
    }
}

fn is_message_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn buttons_of(to: &Destination, options: &[MessageOption]) -> Vec<Value> {
    let Some(ReplyTopic {
        topic,
        button_token,
    }) = &to.replies
    else {
        return Vec::new();
    };
    options
        .iter()
        .filter_map(|option| Some((option, option.reply.as_ref()?)))
        .take(MOST_BUTTONS)
        .map(|(option, reply)| {
            let mut button = json!({
                "action": "http",
                "label": cut(&option.label, LONGEST_LABEL_BYTES),
                "url": format!("{}/{topic}", to.server),
                "method": "POST",
                "body": reply,
                "clear": true,
            });
            if let Some(token) = button_token {
                button["headers"] = json!({ "Authorization": token.bearer() });
            }
            button
        })
        .collect()
}

fn words_of(body: &str) -> String {
    let answer = serde_json::from_str::<Value>(body).ok();
    let words = answer
        .as_ref()
        .and_then(|answer| answer["error"].as_str())
        .unwrap_or(body);
    cut(words, LONGEST_QUOTE_BYTES)
}

fn unescaped(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .map_or_else(|_| body.to_owned(), |answer| answer.to_string())
}

fn text_of(message: &Message, buttons: usize) -> String {
    let options = message
        .options
        .iter()
        .map(|option| format!("\n- {}", option.label));
    let held = message.held.iter().map(|line| format!("\n- {line}"));
    let has_more_than_buttons = buttons > 0 && buttons < message.options.len();
    let how = has_more_than_buttons.then(|| format!("\n{ANSWERED_AT_A_TERMINAL}"));
    std::iter::once(message.line.clone())
        .chain(options)
        .chain(how)
        .chain(held)
        .collect()
}

fn cut(text: &str, longest: usize) -> String {
    if text.len() <= longest {
        return text.to_owned();
    }
    format!("{}…", &text[..text.floor_char_boundary(longest)])
}
