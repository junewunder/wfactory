use serde_json::Value;

const EVIDENCE_CHARS: usize = 120;
const BEFORE_THE_DIFFERENCE: usize = 40;

pub(crate) struct Divergence {
    pub(crate) journal: String,
    pub(crate) program: String,
}

pub(crate) fn divergence(
    journaled_kind: &str,
    journaled: &Value,
    asked_kind: &str,
    asked: &Value,
) -> Divergence {
    if journaled_kind != asked_kind {
        return Divergence {
            journal: format!("{journaled_kind} {}", bounded(journaled)),
            program: format!("{asked_kind} {}", bounded(asked)),
        };
    }
    let mut path = String::new();
    let (journaled_there, asked_there) = first_difference(journaled, asked, &mut path);
    let at = if path.is_empty() {
        String::from("its input")
    } else {
        path
    };
    let (journal, program) = match (journaled_there, asked_there) {
        (Some(Value::String(was)), Some(Value::String(now))) => {
            let from = first_differing_char(was, now);
            (excerpt(was, from), excerpt(now, from))
        }
        (was, now) => (evidence(was), evidence(now)),
    };
    Divergence {
        journal: format!("{journaled_kind} with {at} {journal}"),
        program: format!("{asked_kind} with {at} {program}"),
    }
}

fn first_difference<'a>(
    journaled: &'a Value,
    asked: &'a Value,
    path: &mut String,
) -> (Option<&'a Value>, Option<&'a Value>) {
    match (journaled, asked) {
        (Value::Object(was), Value::Object(now)) => {
            let mut keys: Vec<&String> = was.keys().chain(now.keys()).collect();
            keys.sort();
            keys.dedup();
            let Some(key) = keys.into_iter().find(|key| was.get(*key) != now.get(*key)) else {
                return (Some(journaled), Some(asked));
            };
            push_key(path, key);
            match (was.get(key), now.get(key)) {
                (Some(was), Some(now)) => first_difference(was, now, path),
                there => there,
            }
        }
        (Value::Array(was), Value::Array(now)) => {
            let Some(index) = (0..was.len().max(now.len())).find(|i| was.get(*i) != now.get(*i))
            else {
                return (Some(journaled), Some(asked));
            };
            path.push_str(&format!("[{index}]"));
            match (was.get(index), now.get(index)) {
                (Some(was), Some(now)) => first_difference(was, now, path),
                there => there,
            }
        }
        _ => (Some(journaled), Some(asked)),
    }
}

fn push_key(path: &mut String, key: &str) {
    let plain = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if plain {
        if !path.is_empty() {
            path.push('.');
        }
        path.push_str(key);
    } else {
        path.push_str(&format!("[{}]", Value::from(key)));
    }
}

fn evidence(there: Option<&Value>) -> String {
    match there {
        None => String::from("absent"),
        Some(value) => format!("= {}", bounded(value)),
    }
}

pub(crate) fn bounded(value: &Value) -> String {
    let whole = value.to_string();
    let chars = whole.chars().count();
    if chars <= EVIDENCE_CHARS {
        return whole;
    }
    let kept: String = whole.chars().take(EVIDENCE_CHARS).collect();
    format!("{kept}… ({chars} chars)")
}

fn first_differing_char(was: &str, now: &str) -> usize {
    was.chars()
        .zip(now.chars())
        .take_while(|(a, b)| a == b)
        .count()
}

fn excerpt(text: &str, from: usize) -> String {
    let chars = text.chars().count();
    let start = from.saturating_sub(BEFORE_THE_DIFFERENCE);
    let end = (start + EVIDENCE_CHARS).min(chars);
    let kept: String = text.chars().skip(start).take(end - start).collect();
    let quoted = Value::from(kept).to_string();
    let quoted = &quoted[1..quoted.len() - 1];
    let before = if start > 0 { "…" } else { "" };
    let after = if end < chars { "…" } else { "" };
    if start == 0 && end == chars {
        format!("= \"{quoted}\"")
    } else {
        format!("= \"{before}{quoted}{after}\" ({chars} chars, differing from char {from})")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_added_check_is_named_by_its_index_in_may_run() {
        let prompt = "p".repeat(20_000);
        let found = divergence(
            "session",
            &json!({"prompt": prompt, "may_run": ["a", "b"]}),
            "session",
            &json!({"prompt": prompt, "may_run": ["a", "b", "added_check"]}),
        );
        assert_eq!(found.journal, "session with may_run[2] absent");
        assert_eq!(found.program, "session with may_run[2] = \"added_check\"");
    }

    #[test]
    fn a_long_multibyte_prompt_change_shows_an_excerpt_around_the_first_differing_char() {
        let shared = "ü🦀".repeat(5_000);
        let found = divergence(
            "session",
            &json!({"prompt": format!("{shared}old tail")}),
            "session",
            &json!({"prompt": format!("{shared}new tail")}),
        );
        assert!(
            found.journal.starts_with("session with prompt = \"…"),
            "{}",
            found.journal
        );
        assert!(
            found
                .journal
                .contains("old tail\" (10008 chars, differing from char 10000)"),
            "{}",
            found.journal
        );
        assert!(found.program.contains("new tail\""), "{}", found.program);
        assert!(found.journal.len() < 600, "{}", found.journal.len());
    }

    #[test]
    fn a_kind_change_shows_both_kinds_with_bounded_inputs() {
        let found = divergence(
            "session",
            &json!({"prompt": "x".repeat(10_000)}),
            "check",
            &json!({"name": "xtask_check"}),
        );
        assert!(
            found.journal.starts_with("session {\"prompt\":\"xxx"),
            "{}",
            found.journal
        );
        assert!(
            found.journal.ends_with("… (10013 chars)"),
            "{}",
            found.journal
        );
        assert_eq!(found.program, "check {\"name\":\"xtask_check\"}");
    }

    #[test]
    fn odd_keys_are_quoted_in_the_path() {
        let found = divergence("x", &json!({"a b": 1}), "x", &json!({"a b": 2}));
        assert_eq!(found.journal, "x with [\"a b\"] = 1");
    }
}
