use std::path::Path;

const LONGEST_EVENT: usize = 1000;
const NAMES_AND_CODE: usize = 100;
const LONGEST_VALUE: usize = 200;
const LONGEST_DIR: usize = 300;
const COUNT_OF_THE_REST: usize = 40;
const NAMES_A_TEXT: [&str; 6] = ["--title", "-t", "--body", "-b", "--comment", "-c"];
const NAMES_A_TEXT_OF_A_REVIEW: [&str; 2] = ["--body", "-b"];
const NAMES_A_FIELD: [&str; 4] = ["--raw-field=", "--field=", "-f", "-F"];
const OPERATIONS: [&str; 3] = ["query", "mutation", "subscription"];

pub(crate) fn ran(dir: &Path, args: &[&str], about: Option<&str>, code: Option<i32>) {
    let dir = dir.display().to_string();
    let dir = if in_json(&dir) > LONGEST_DIR {
        left_out(&dir)
    } else {
        dir
    };
    let room = LONGEST_EVENT - NAMES_AND_CODE - in_json(&dir);
    let args = Words::of_call(args);
    let about = about.map(|about| {
        let words = about.split(' ').map(str::to_owned).collect();
        let kept_for_args = in_json(&args.shown.join(" ")).min(room / 2);
        Words {
            shown: words,
            query: None,
        }
        .within(room - kept_for_args)
    });
    let args = args.within(room - about.as_deref().map_or(0, in_json));
    tracing::debug!(name: "gh.run", args, about, dir = %dir, code, "gh.run");
}

pub(crate) fn shown(args: &[&str]) -> String {
    Words::of_call(args).within(LONGEST_EVENT / 2)
}

struct Words {
    shown: Vec<String>,
    query: Option<usize>,
}

impl Words {
    fn of_call(args: &[&str]) -> Words {
        let asks_graphql = args.first() == Some(&"api") && args.contains(&"graphql");
        let names_a_text = match args.get(1) {
            Some(&"review") => &NAMES_A_TEXT_OF_A_REVIEW[..],
            _ => &NAMES_A_TEXT[..],
        };
        let mut words = Words {
            shown: Vec::new(),
            query: None,
        };
        let mut text_is_next = false;
        for (at, arg) in args.iter().enumerate() {
            let (flag, value) = attached(arg);
            words.shown.push(match value.split_once('=') {
                _ if text_is_next => left_out(arg),
                Some(("query", text)) if asks_graphql => {
                    words.query = Some(at);
                    format!("{flag}query={}", name_of(text))
                }
                Some((name @ ("title" | "--title" | "body" | "--body" | "--comment"), text)) => {
                    format!("{flag}{name}={}", left_out(text))
                }
                _ if in_json(arg) <= LONGEST_VALUE => (*arg).to_owned(),
                Some((name, text)) if is_a_name(name) => {
                    format!("{flag}{name}={}", left_out(text))
                }
                _ => left_out(arg),
            });
            text_is_next = !text_is_next && names_a_text.contains(arg);
        }
        words
    }

    fn within(self, room: usize) -> String {
        let all = self.shown.join(" ");
        if in_json(&all) <= room {
            return all;
        }
        let query = self.query.map_or(0, |at| in_json(&self.shown[at]) + 1);
        let mut left = room.saturating_sub(COUNT_OF_THE_REST + query);
        let mut kept = Vec::new();
        let mut rest = Vec::new();
        for (at, word) in self.shown.iter().enumerate() {
            let needed = in_json(word) + 1;
            if self.query == Some(at) {
                kept.push(word.as_str());
            } else if rest.is_empty() && needed <= left {
                left -= needed;
                kept.push(word.as_str());
            } else {
                rest.push(word.as_str());
            }
        }
        format!(
            "{} (and {} more, {} bytes)",
            kept.join(" "),
            rest.len(),
            rest.join(" ").len()
        )
    }
}

fn attached(arg: &str) -> (&str, &str) {
    NAMES_A_FIELD
        .iter()
        .find(|flag| arg.starts_with(*flag))
        .map_or(("", arg), |flag| arg.split_at(flag.len()))
}

fn name_of(query: &str) -> String {
    let named = OPERATIONS
        .iter()
        .find_map(|operation| query.trim_start().strip_prefix(operation))
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .map(|rest| {
            let rest = rest.trim_start();
            &rest[..rest
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(rest.len())]
        })
        .filter(|name| !name.is_empty() && name.len() <= LONGEST_VALUE);
    match named {
        Some(name) => format!("{name} {}", left_out(query)),
        None => format!("(no name, {} bytes)", query.len()),
    }
}

fn is_a_name(text: &str) -> bool {
    text.len() <= LONGEST_VALUE / 2
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_[]".contains(c))
}

fn left_out(text: &str) -> String {
    format!("({} bytes)", text.len())
}

fn in_json(text: &str) -> usize {
    serde_json::Value::from(text).to_string().len() - 2
}
