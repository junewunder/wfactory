use std::collections::{BTreeMap, BTreeSet};

use super::reading::Step;
use super::{Scope, Simple, Word, is_keyword};

const OPENS: [&str; 6] = ["if", "while", "until", "for", "select", "case"];
const CLOSES: [&str; 3] = ["fi", "done", "esac"];

#[derive(Default)]
struct TimesSet {
    in_all: usize,
    only_sometimes: usize,
}

pub(super) struct Sure {
    not_of: BTreeSet<String>,
}

impl Sure {
    pub(super) fn of(steps: &[Step<'_>]) -> Sure {
        let mut open: usize = 0;
        let mut may_be_skipped = false;
        let mut times: BTreeMap<String, TimesSet> = BTreeMap::new();
        let mut set_from: Vec<(String, &Simple)> = Vec::new();
        for step in steps {
            for simple in step.commands {
                let leading = simple.words_that_steer();
                open += leading.iter().filter(|word| OPENS.contains(word)).count();
                if leading.iter().any(|word| CLOSES.contains(word)) {
                    open = open.saturating_sub(1);
                }
                for set in Scope::default().sets(simple) {
                    let times = times.entry(set.name.clone()).or_default();
                    times.in_all += 1;
                    times.only_sometimes += usize::from(open > 0 || may_be_skipped);
                    set_from.push((set.name, simple));
                }
            }
            may_be_skipped = step.decides_the_next;
        }
        let mut sure = Sure {
            not_of: times
                .into_iter()
                .filter(|(_, times)| times.in_all > 1 && times.only_sometimes > 0)
                .map(|(name, _)| name)
                .collect(),
        };
        for (name, simple) in set_from {
            if !sure.is_sure_of(simple) {
                sure.not_of.insert(name);
            }
        }
        sure
    }

    pub(super) fn is_sure_of(&self, simple: &Simple) -> bool {
        let given = simple
            .redirects
            .iter()
            .filter_map(|(_, word)| word.as_ref());
        let mut words = simple.words.iter().chain(&simple.here_string).chain(given);
        self.not_of.is_empty() || !words.any(|word| self.is_used_in(word))
    }

    fn is_used_in(&self, word: &Word) -> bool {
        let mut items = word.array.iter().flatten();
        word.variables
            .iter()
            .any(|used| self.not_of.contains(&used.name))
            || items.any(|item| self.is_used_in(item))
    }
}

impl Simple {
    fn words_that_steer(&self) -> Vec<&str> {
        let keywords = self
            .words
            .iter()
            .take_while(|word| is_keyword(word))
            .count();
        self.words
            .iter()
            .take(keywords + 1)
            .filter(|word| !word.quoted && !word.is_data)
            .map(|word| word.text.as_str())
            .collect()
    }
}
