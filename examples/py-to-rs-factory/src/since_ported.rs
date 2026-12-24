use std::collections::BTreeMap;

use wf::anyhow;

use crate::committed::Committed;
use crate::port::{port_path, recording_path, rulings_path};
use crate::{Case, Recording, Ruled, Rulings, written_input};

type Answers = BTreeMap<String, String>;

pub struct SincePorted {
    pub ported_at: String,
    pub wanted: Answers,
    before: Answers,
}

impl SincePorted {
    pub fn at(
        landed: &Committed<'_>,
        original: &str,
        recording: &Recording,
        rulings: &Rulings,
    ) -> anyhow::Result<Option<SincePorted>> {
        let port = port_path(original);
        if landed.read_if_there(&port)?.is_none() {
            return Ok(None);
        }
        let last_change = ["log", "-1", "--format=%H", landed.commit, "--", &port];
        let ported_at = String::from(landed.git(&last_change)?.trim());
        let proven_by = Committed {
            tree: landed.tree,
            commit: &ported_at,
        }
        .read_if_there(&recording_path(original))?;
        let Some(Ok(proven_by)) = proven_by.as_deref().map(Recording::read) else {
            return Ok(None);
        };
        let since = SincePorted {
            wanted: wanted(rulings, &recording.cases),
            before: wanted(rulings, &proven_by.cases),
            ported_at,
        };
        Ok((since.wanted != since.before).then_some(since))
    }

    pub fn wanted_from(
        &self,
        landed: &Committed<'_>,
        original: &str,
        rulings: &Rulings,
    ) -> anyhow::Result<[Option<String>; 2]> {
        let path = recording_path(original);
        let mut recorded_from = None;
        for commit in landed.changes_to(std::slice::from_ref(&path))? {
            let then = Committed {
                tree: landed.tree,
                commit: &commit,
            }
            .read_if_there(&path)?;
            let answered_the_same = then
                .as_deref()
                .and_then(|then| Recording::read(then).ok())
                .is_some_and(|then| wanted(rulings, &then.cases) == self.wanted);
            if !answered_the_same {
                break;
            }
            recorded_from = Some(commit);
        }
        let ruled_from = landed.changes_to(&[rulings_path(original)])?;
        Ok([recorded_from, ruled_from.into_iter().next()])
    }

    pub fn told(&self) -> String {
        let changed: String = self
            .wanted
            .iter()
            .filter_map(|(input, now)| {
                let before = self.before.get(input).filter(|before| *before != now)?;
                Some(format!(
                    "\n  input:  {input}\n  before: {before}\n  now:    {now}\n"
                ))
            })
            .collect();
        let mut told = String::new();
        if !changed.is_empty() {
            told.push_str(&format!(
                "These recorded inputs have another answer now:\n{changed}"
            ));
        }
        let only_in = |one: &Answers, other: &Answers| {
            let inputs = one.keys();
            inputs.filter(|input| !other.contains_key(*input)).count()
        };
        let (new, gone) = (
            only_in(&self.wanted, &self.before),
            only_in(&self.before, &self.wanted),
        );
        if new + gone > 0 {
            told.push_str(&format!(
                "\nThe recording holds {new} inputs it did not hold then, and no longer holds {gone} that it did.\n"
            ));
        }
        told
    }
}

fn wanted(rulings: &Rulings, cases: &[Case]) -> Answers {
    let Ruled { cases, .. } = rulings.over(cases.to_vec());
    cases
        .into_iter()
        .map(|case| (written_input(&case.input), case.answer))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Answers, SincePorted};

    fn answers(written: &[(&str, &str)]) -> Answers {
        written
            .iter()
            .map(|(input, answer)| (String::from(*input), String::from(*answer)))
            .collect()
    }

    #[test]
    fn a_changed_answer_is_told_with_both_and_an_input_on_one_side_only_is_counted() {
        let since = SincePorted {
            ported_at: String::from("0123456789ab"),
            before: answers(&[("whole 1", "whole 2"), ("whole 3", "whole 4")]),
            wanted: answers(&[
                ("whole 1", "raises ValueError"),
                ("whole 5", "whole 6"),
                ("whole 7", "whole 8"),
            ]),
        };
        assert_eq!(
            since.told(),
            "These recorded inputs have another answer now:\n\n  input:  whole 1\n  before: whole 2\n  now:    raises ValueError\n\nThe recording holds 2 inputs it did not hold then, and no longer holds 1 that it did.\n"
        );
    }
}
