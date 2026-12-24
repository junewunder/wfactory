use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    New,
    AskedFor,
    Further,
}

impl FindingKind {
    pub const ALL: [FindingKind; 3] = [
        FindingKind::New,
        FindingKind::AskedFor,
        FindingKind::Further,
    ];

    pub fn name(self) -> &'static str {
        match self {
            FindingKind::New => "new",
            FindingKind::AskedFor => "asked_for",
            FindingKind::Further => "further",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub kind: FindingKind,
    pub asked_before: bool,
    pub finding: String,
}

pub(crate) const KINDS_FOR_TOOLS: &str = "A finding's `asked_before` is true if an earlier review of this work asked for it and it is still open. Its `kind` is `new` if the last fix caused it or it is still open from an earlier review, `asked_for` if something the work was asked to do is missing or something that worked before the change is broken, and `further` for anything else that was already there when an earlier review looked.";
pub(crate) const KINDS_FOR_COMMANDS: &str = "The kind is `new` if the last fix caused it, `still_open` if an earlier review of this work asked for it and it is still open, `asked_for` if something the work was asked to do is missing or something that worked before the change is broken, and `further` for anything else that was already there when an earlier review looked.";
pub const STILL_OPEN: &str = "still_open";
const HOW_A_FINDING_IS_WRITTEN: &str = "write a finding as KIND: TEXT, where KIND is one of new, still_open, asked_for or further, and TEXT says where, what is wrong, and why";

impl FromStr for Finding {
    type Err = String;

    fn from_str(text: &str) -> Result<Finding, String> {
        let refused = || format!("{HOW_A_FINDING_IS_WRITTEN}; found {text:?}");
        let (head, finding) = text.split_once(':').ok_or_else(refused)?;
        let finding = finding.trim();
        if finding.is_empty() {
            return Err(refused());
        }
        let head = head.trim();
        let asked_before = head == STILL_OPEN;
        let kind = FindingKind::ALL
            .into_iter()
            .find(|kind| kind.name() == head)
            .or(asked_before.then_some(FindingKind::New))
            .ok_or_else(refused)?;
        Ok(Finding {
            kind,
            asked_before,
            finding: finding.to_owned(),
        })
    }
}

pub fn as_one_list<'t>(findings: impl IntoIterator<Item = &'t str>) -> String {
    let findings: Vec<&str> = findings.into_iter().map(str::trim).collect();
    if let [only] = findings[..] {
        return only.to_owned();
    }
    let items: Vec<String> = (1..)
        .zip(findings)
        .map(|(number, finding)| {
            let lines: Vec<String> = finding
                .lines()
                .enumerate()
                .map(|(at, line)| match at {
                    0 => format!("{number}. {line}"),
                    _ if line.is_empty() => String::new(),
                    _ => format!("   {line}"),
                })
                .collect();
            lines.join("\n")
        })
        .collect();
    items.join("\n\n")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sorted {
    pub(crate) held_back_for: Vec<String>,
    pub(crate) set_aside: Vec<String>,
}

pub(crate) fn sorted_in_a_later_review(findings: &[Finding], asked_earlier: &[String]) -> Sorted {
    let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let asked_earlier: Vec<String> = asked_earlier.iter().map(|text| one_line(text)).collect();
    let mut sorted = Sorted::default();
    for one in findings {
        let repeats = one_line(&one.finding);
        let holds = one.kind != FindingKind::Further
            || one.asked_before
            || asked_earlier.iter().any(|asked| asked.contains(&repeats));
        let side = match holds {
            true => &mut sorted.held_back_for,
            false => &mut sorted.set_aside,
        };
        side.push(one.finding.clone());
    }
    sorted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(kind: FindingKind, asked_before: bool, text: &str) -> Finding {
        Finding {
            kind,
            asked_before,
            finding: text.to_owned(),
        }
    }

    #[test]
    fn only_a_further_finding_no_earlier_review_asked_for_is_set_aside() {
        let asked = [String::from(
            "1. The bell rings\n   twice.\n\n2. It is loud.",
        )];
        for (kind, asked_before, text, holds) in [
            (FindingKind::New, false, "The lamp is dark.", true),
            (FindingKind::AskedFor, false, "The lamp is dark.", true),
            (FindingKind::Further, true, "The lamp is dark.", true),
            (FindingKind::Further, false, "The bell rings twice.", true),
            (FindingKind::Further, false, "The lamp is dark.", false),
        ] {
            let sorted = sorted_in_a_later_review(&[finding(kind, asked_before, text)], &asked);
            assert_eq!(
                (sorted.held_back_for.len(), sorted.set_aside.len()),
                if holds { (1, 0) } else { (0, 1) },
                "{kind:?} {asked_before} {text}"
            );
        }
    }

    #[test]
    fn a_finding_is_read_from_its_kind_and_its_words() {
        assert_eq!(
            "still_open: src/bell.rs:3 rings".parse(),
            Ok(finding(FindingKind::New, true, "src/bell.rs:3 rings"))
        );
        for kind in FindingKind::ALL {
            assert_eq!(
                format!("{}: it rings", kind.name()).parse(),
                Ok(finding(kind, false, "it rings"))
            );
        }
        for refused in ["it rings", "loud: it rings", "new:  "] {
            let why = refused.parse::<Finding>().unwrap_err();
            assert!(why.contains("KIND: TEXT"), "{why}");
        }
    }

    #[test]
    fn one_finding_is_its_own_words_and_several_are_a_numbered_list() {
        assert_eq!(as_one_list(["It rings."]), "It rings.");
        assert_eq!(
            as_one_list(["It rings.\n\n1. at noon", "It is loud."]),
            "1. It rings.\n\n   1. at noon\n\n2. It is loud."
        );
    }
}
