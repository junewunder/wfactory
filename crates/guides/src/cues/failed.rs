use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::Path;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use wf::FailedHere;
use wf::first_look::WorkTree;

use super::{By, Called, Distance, Told};
use crate::checkout::in_checkout;
use crate::guide::Guide;
use crate::personal::ForSession;

pub const KEY: &str = "failed";
const FORM: &str = "failed = { check = \"tests\", output = \"some text it printed\" }";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

impl Failed {
    fn is_about(&self, name: &str) -> bool {
        self.check.as_deref().is_none_or(|check| check == name)
    }

    fn distance(&self) -> Distance {
        let left_open = [&self.check, &self.output]
            .into_iter()
            .filter(|part| part.is_none());
        Distance {
            parts_left_open: left_open.count(),
            ..Distance::default()
        }
    }

    pub fn in_words(&self) -> String {
        let check = self.check.iter().map(|check| format!("check {check}"));
        let output = self.output.iter().map(|text| format!("output {text:?}"));
        check.chain(output).collect::<Vec<_>>().join("; ")
    }
}

pub fn read(written: toml::Value, faults: &mut Vec<String>) -> Option<Failed> {
    let read = written.try_into::<Failed>().ok();
    let Some(failed) = read.filter(|it| it.check.is_some() || it.output.is_some()) else {
        faults.push(format!(
            "its {KEY} names neither a check nor a text of its output: write {FORM}, or one of the two"
        ));
        return None;
    };
    for (part, written) in [("check", &failed.check), ("output", &failed.output)] {
        if written
            .as_ref()
            .is_some_and(|it| it.trim().is_empty() || it.lines().count() != 1)
        {
            faults.push(format!(
                "{part} of {KEY} is not one line with something in it: each line of the output is looked at by itself"
            ));
        }
    }
    Some(failed)
}

pub fn for_a_failure(
    checkout: &Path,
    name: &str,
    output: impl BufRead,
) -> anyhow::Result<Vec<Guide>> {
    those_about(in_checkout(checkout)?.guides, name, output)
}

fn those_about(
    mut guides: Vec<Guide>,
    name: &str,
    output: impl BufRead,
) -> anyhow::Result<Vec<Guide>> {
    guides.retain(|guide| guide.failed.as_ref().is_some_and(|it| it.is_about(name)));
    let texts = guides.iter().filter_map(text_wanted).collect();
    let held =
        held_by(output, texts).with_context(|| format!("cannot read what {name} printed"))?;
    guides.retain(|guide| text_wanted(guide).is_none_or(|text| held.contains(text)));
    Ok(guides)
}

fn text_wanted(guide: &Guide) -> Option<&str> {
    guide.failed.as_ref()?.output.as_deref()
}

fn held_by(output: impl BufRead, texts: BTreeSet<&str>) -> std::io::Result<BTreeSet<String>> {
    let mut wanted = texts;
    let mut held = BTreeSet::new();
    let mut lines = output.split(b'\n');
    while !wanted.is_empty()
        && let Some(raw) = lines.next()
    {
        for line in failures::lines_in(&raw?) {
            wanted.retain(|text| {
                let is_held = line.contains(text);
                if is_held {
                    held.insert((*text).to_owned());
                }
                !is_held
            });
        }
    }
    Ok(held)
}

pub fn called_for(failed: &FailedHere) -> anyhow::Result<Vec<Called>> {
    let mut every = in_checkout(&failed.checkout)?.guides;
    if let Some(tree) = WorkTree::around(&failed.checkout) {
        every.extend(ForSession::at(failed.step).beside(&tree));
    }
    let mut called = Vec::new();
    for run in &failed.runs {
        let guides = match File::open(&run.output) {
            Ok(output) => those_about(every.clone(), &run.name, BufReader::new(output)),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                those_about(every.clone(), &run.name, std::io::empty())
            }
            Err(error) => {
                Err(error).with_context(|| format!("cannot open {}", run.output.display()))
            }
        }?;
        called.extend(guides.into_iter().map(|guide| {
            Called {
                distance: guide
                    .failed
                    .as_ref()
                    .map(Failed::distance)
                    .unwrap_or_default(),
                told: Told::ClosestFirst,
                guide,
                by: By::Failure(run.name.clone()),
            }
        }));
    }
    Ok(called)
}

#[cfg(test)]
mod tests {
    use super::held_by;

    #[test]
    fn a_text_is_found_on_any_line_whatever_colours_and_bytes_are_around_it() {
        let output = b"\x1b[31merror\x1b[0m: no lamp\nfirst\rsecond\n\xff lit\nlast";
        let held = |text: &str| {
            let held = held_by(&output[..], [text].into()).unwrap();
            held.contains(text)
        };
        for text in ["error: no lamp", "second", " lit", "last"] {
            assert!(held(text), "{text}");
        }
        for text in ["Error: no lamp", "lamp first", "firstsecond"] {
            assert!(!held(text), "{text}");
        }
    }
}
