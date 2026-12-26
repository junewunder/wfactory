use serde::{Deserialize, Serialize};

use crate::offered::counted;

const UNLIKELY: f64 = 0.05;
const ROUNDING: f64 = 1e-9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    TooFewSessionsToSay,
    Gone,
    NotSeenSinceButCouldBeChance,
    StillThereButClearlyRarer,
    StillThere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HadIt {
    pub sessions: usize,
    pub judged: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Change {
    pub verdict: Verdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chance_if_unchanged: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clean_sessions_still_needed: Option<usize>,
}

impl HadIt {
    fn without_it(self) -> usize {
        self.judged.saturating_sub(self.sessions)
    }

    fn percent(self) -> String {
        percent(self.sessions as f64 / self.judged.max(1) as f64)
    }

    pub(crate) fn clean(judged: usize) -> HadIt {
        HadIt {
            sessions: 0,
            judged,
        }
    }

    pub(crate) fn clean_sessions_that_show_it_gone(self) -> Option<usize> {
        if self.sessions == 0 {
            return None;
        }
        let shows_it = |clean| is_unlikely(chance_of_so_few(self, HadIt::clean(clean)));
        let mut too_few = 0;
        let mut enough = 1;
        while !shows_it(enough) {
            too_few = enough;
            enough *= 2;
        }
        while enough - too_few > 1 {
            let between = too_few + (enough - too_few) / 2;
            if shows_it(between) {
                enough = between;
            } else {
                too_few = between;
            }
        }
        Some(enough)
    }
}

fn is_unlikely(chance: f64) -> bool {
    chance <= UNLIKELY * (1.0 + ROUNDING)
}

pub(crate) fn chance_of_so_few(before: HadIt, after: HadIt) -> f64 {
    let with_it = before.sessions + after.sessions;
    let without_it = before.without_it() + after.without_it();
    let judged_after = after.sessions + after.without_it();
    let fewest = judged_after.saturating_sub(without_it);
    let most = with_it.min(judged_after);
    let likeliest = ((judged_after + 1) * (with_it + 1) / (with_it + without_it + 2))
        .min(most)
        .max(fewest);
    let one_more = |n: usize| {
        let ways = (with_it - n) as f64 * (judged_after - n) as f64;
        ways / ((n + 1) as f64 * (without_it + n + 1 - judged_after) as f64)
    };
    let (mut so_few, mut any) = (0.0, 0.0);
    let mut add = |n: usize, weight: f64| {
        any += weight;
        if n <= after.sessions {
            so_few += weight;
        }
    };
    add(likeliest, 1.0);
    let mut weight = 1.0;
    for n in likeliest..most {
        weight *= one_more(n);
        add(n + 1, weight);
    }
    weight = 1.0;
    for n in (fewest..likeliest).rev() {
        weight /= one_more(n);
        add(n, weight);
    }
    so_few / any
}

pub(crate) fn percent(share: f64) -> String {
    let percent = share * 100.0;
    if percent <= 0.0 {
        String::from("0%")
    } else if percent < 0.1 {
        String::from("less than 0.1%")
    } else if percent < 10.0 {
        format!("{percent:.1}%")
    } else {
        format!("{percent:.0}%")
    }
}

impl Change {
    pub fn between(before: HadIt, after: HadIt, min_sessions: usize) -> Change {
        if before.judged.min(after.judged) < min_sessions {
            return Change {
                verdict: Verdict::TooFewSessionsToSay,
                chance_if_unchanged: None,
                clean_sessions_still_needed: None,
            };
        }
        let chance = chance_of_so_few(before, after);
        let verdict = match (after.sessions, is_unlikely(chance)) {
            (0, true) => Verdict::Gone,
            (0, false) => Verdict::NotSeenSinceButCouldBeChance,
            (_, true) => Verdict::StillThereButClearlyRarer,
            (_, false) => Verdict::StillThere,
        };
        Change {
            verdict,
            chance_if_unchanged: Some(chance),
            clean_sessions_still_needed: (verdict == Verdict::NotSeenSinceButCouldBeChance)
                .then(|| before.clean_sessions_that_show_it_gone())
                .flatten()
                .map(|needed| needed.saturating_sub(after.judged)),
        }
    }

    pub fn human(&self, before: HadIt, after: HadIt) -> String {
        let chance = self.chance_if_unchanged.map_or_else(String::new, |chance| {
            format!(
                "chance of so few after if nothing had changed: {}",
                percent(chance.max(f64::MIN_POSITIVE))
            )
        });
        let rates = || {
            format!(
                "{} of judged sessions before, {} after",
                before.percent(),
                after.percent()
            )
        };
        match self.verdict {
            Verdict::TooFewSessionsToSay => String::from("too few sessions to say"),
            Verdict::Gone => format!("gone ({chance})"),
            Verdict::NotSeenSinceButCouldBeChance => {
                let settles = self.clean_sessions_still_needed.map_or_else(
                    || {
                        String::from(
                            "no judged session before had it either, so no number of clean sessions would settle it",
                        )
                    },
                    |needed| format!("{} would settle it", counted(needed, "more clean session")),
                );
                format!("not seen since, but that could be chance: {settles} ({chance})")
            }
            Verdict::StillThereButClearlyRarer => {
                format!("still there, but clearly rarer: {} ({chance})", rates())
            }
            Verdict::StillThere => {
                format!("still there, and not clearly rarer: {} ({chance})", rates())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn had_it(sessions: usize, judged: usize) -> HadIt {
        HadIt { sessions, judged }
    }

    fn change(before: (usize, usize), after: (usize, usize)) -> Change {
        Change::between(had_it(before.0, before.1), had_it(after.0, after.1), 8)
    }

    fn ways(of: usize, picked: usize) -> f64 {
        (0..picked).fold(1.0, |ways, n| ways * (of - n) as f64 / (n + 1) as f64)
    }

    #[test]
    fn the_verdict_weighs_how_common_the_friction_was_before() {
        use Verdict::{
            Gone, NotSeenSinceButCouldBeChance, StillThere, StillThereButClearlyRarer,
            TooFewSessionsToSay,
        };
        for (before, after, verdict, needed) in [
            ((2, 40), (0, 8), NotSeenSinceButCouldBeChance, Some(130)),
            ((20, 40), (0, 8), Gone, None),
            ((1, 100), (0, 100), NotSeenSinceButCouldBeChance, Some(1800)),
            ((1, 100), (0, 1899), NotSeenSinceButCouldBeChance, Some(1)),
            ((1, 100), (0, 1900), Gone, None),
            ((0, 40), (0, 40), NotSeenSinceButCouldBeChance, None),
            ((30, 40), (4, 40), StillThereButClearlyRarer, None),
            ((30, 40), (29, 40), StillThere, None),
            ((4, 40), (30, 40), StillThere, None),
            ((40, 40), (40, 40), StillThere, None),
            ((7, 7), (0, 40), TooFewSessionsToSay, None),
        ] {
            let found = change(before, after);
            assert_eq!(
                (found.verdict, found.clean_sessions_still_needed),
                (verdict, needed),
                "{before:?} before and {after:?} after"
            );
        }
    }

    #[test]
    fn the_chance_is_the_share_of_all_ways_to_deal_the_sessions_out() {
        for judged_before in 1..9 {
            for judged_after in 1..9 {
                for before in 0..=judged_before {
                    for after in 0..=judged_after {
                        let with_it = before + after;
                        let so_few: f64 = (0..=after)
                            .filter(|n| with_it - n <= judged_before)
                            .map(|n| ways(judged_after, n) * ways(judged_before, with_it - n))
                            .sum();
                        let expected = so_few / ways(judged_before + judged_after, with_it);
                        let found = chance_of_so_few(
                            had_it(before, judged_before),
                            had_it(after, judged_after),
                        );
                        assert!(
                            (found - expected).abs() < 1e-12,
                            "{before} of {judged_before}, {after} of {judged_after}: {found}, not {expected}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn thousands_of_sessions_still_give_a_chance() {
        let unchanged = change((25_000, 50_000), (25_000, 50_000));
        let chance = unchanged.chance_if_unchanged.unwrap_or_default();
        assert!((0.5..0.51).contains(&chance), "{chance}");
        let rarer = change((50_000, 50_000), (1, 50_000));
        assert_eq!(rarer.verdict, Verdict::StillThereButClearlyRarer);
    }

    #[test]
    fn the_words_give_the_chance_and_the_rates_or_what_is_still_needed() {
        for (before, after, words) in [
            (
                (2, 40),
                (0, 8),
                "not seen since, but that could be chance: 130 more clean sessions would settle it (chance of so few after if nothing had changed: 69%)",
            ),
            (
                (0, 40),
                (0, 8),
                "not seen since, but that could be chance: no judged session before had it either, so no number of clean sessions would settle it (chance of so few after if nothing had changed: 100%)",
            ),
            (
                (20, 40),
                (0, 8),
                "gone (chance of so few after if nothing had changed: 0.8%)",
            ),
            (
                (30, 40),
                (4, 40),
                "still there, but clearly rarer: 75% of judged sessions before, 10% after (chance of so few after if nothing had changed: less than 0.1%)",
            ),
            (
                (4, 40),
                (4, 40),
                "still there, and not clearly rarer: 10% of judged sessions before, 10% after (chance of so few after if nothing had changed: 64%)",
            ),
        ] {
            assert_eq!(
                change(before, after).human(had_it(before.0, before.1), had_it(after.0, after.1)),
                words
            );
        }
    }
}
