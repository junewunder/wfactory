use std::collections::BTreeMap;

const ROUNDS: usize = 4_000;
const UNLIKELY: f64 = 0.05;
const DEVIATIONS_THAT_ARE_UNLIKELY: f64 = 1.96;
const ROUNDING: f64 = 1e-9;
const SEED: u64 = 0x5EED;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chance {
    pub difference: f64,
    pub of_so_much: f64,
    deviation: f64,
}

pub struct Dealt<T> {
    pub is_after: bool,
    pub value: T,
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        ((u128::from(self.next()) * end as u128) >> u64::BITS) as usize
    }

    fn shuffle(&mut self, sides: &mut [bool]) {
        for last in (1..sides.len()).rev() {
            sides.swap(last, self.below(last + 1));
        }
    }
}

impl Chance {
    fn by_dealing_again(
        mut sides: Vec<Vec<bool>>,
        difference: impl Fn(&[Vec<bool>]) -> f64,
    ) -> Chance {
        let seen = difference(&sides);
        let mut random = Random(SEED);
        let (mut as_much, mut squares) = (1, 0.0);
        for _ in 0..ROUNDS {
            for alike in &mut sides {
                random.shuffle(alike);
            }
            let dealt = difference(&sides);
            squares += dealt * dealt;
            as_much += usize::from(dealt.abs() >= seen.abs() - ROUNDING);
        }
        Chance {
            difference: seen,
            of_so_much: as_much as f64 / (ROUNDS + 1) as f64,
            deviation: (squares / ROUNDS as f64).sqrt(),
        }
    }

    pub fn of_values(alike: &[Vec<Dealt<f64>>]) -> Chance {
        let scores: Vec<Vec<f64>> = alike.iter().map(|group| scores(group)).collect();
        Chance::by_dealing_again(sides(alike), |sides| {
            scores
                .iter()
                .zip(sides)
                .flat_map(|(scores, sides)| scores.iter().zip(sides))
                .filter(|(_, is_after)| **is_after)
                .map(|(score, _)| score)
                .sum()
        })
    }

    pub fn of_kinds(alike: &[Vec<Dealt<String>>]) -> Chance {
        let kinds: Vec<Vec<usize>> = alike.iter().map(|group| numbered(group)).collect();
        Chance::by_dealing_again(sides(alike), |sides| {
            kinds
                .iter()
                .zip(sides)
                .map(|(kinds, sides)| kinds.len() as f64 * shares_apart(kinds, sides))
                .sum()
        })
    }

    pub fn is_unlikely(&self) -> bool {
        self.of_so_much <= UNLIKELY
    }

    pub fn sessions_that_would_show_it(&self, sessions: usize) -> Option<usize> {
        if self.difference.abs() <= ROUNDING {
            return None;
        }
        let times = DEVIATIONS_THAT_ARE_UNLIKELY * self.deviation / self.difference;
        let needed = (sessions as f64 * times * times).ceil() as usize;
        Some(needed.max(sessions + 1))
    }
}

fn sides<T>(alike: &[Vec<Dealt<T>>]) -> Vec<Vec<bool>> {
    alike
        .iter()
        .map(|group| group.iter().map(|dealt| dealt.is_after).collect())
        .collect()
}

fn scores(group: &[Dealt<f64>]) -> Vec<f64> {
    let count = |is: &dyn Fn(f64) -> bool| group.iter().filter(|one| is(one.value)).count() as f64;
    group
        .iter()
        .map(|one| {
            let below = count(&|value| value < one.value);
            let above = count(&|value| value > one.value);
            (below - above) / (group.len() + 1) as f64
        })
        .collect()
}

fn numbered(group: &[Dealt<String>]) -> Vec<usize> {
    let mut numbers = BTreeMap::new();
    group
        .iter()
        .map(|one| {
            let next = numbers.len();
            *numbers.entry(one.value.as_str()).or_insert(next)
        })
        .collect()
}

fn shares_apart(kinds: &[usize], sides: &[bool]) -> f64 {
    let after = sides.iter().filter(|is_after| **is_after).count();
    let before = sides.len() - after;
    if before == 0 || after == 0 {
        return 0.0;
    }
    let mut apart = vec![0.0; kinds.len()];
    for (kind, is_after) in kinds.iter().zip(sides) {
        apart[*kind] += if *is_after {
            1.0 / after as f64
        } else {
            -1.0 / before as f64
        };
    }
    apart.iter().map(|share| share.abs()).sum::<f64>() / 2.0
}

#[cfg(test)]
mod tests {
    use super::{Chance, Dealt};

    fn had_it(before: (usize, usize), after: (usize, usize)) -> Vec<Dealt<f64>> {
        [(false, before), (true, after)]
            .into_iter()
            .flat_map(|(is_after, (with_it, of))| {
                (0..of).map(move |n| Dealt {
                    is_after,
                    value: f64::from(u8::from(n < with_it)),
                })
            })
            .collect()
    }

    #[test]
    fn the_chance_is_near_that_of_every_way_to_deal_the_sessions_out() {
        for (before, after, exact) in [
            ((8, 8), (0, 8), 0.000_155),
            ((6, 8), (1, 8), 0.040_6),
            ((5, 8), (2, 8), 0.314_7),
            ((4, 8), (4, 8), 1.0),
        ] {
            let found = Chance::of_values(&[had_it(before, after)]);
            assert!(
                (found.of_so_much - exact).abs() < 0.03,
                "{before:?} {after:?}: {found:?}, not {exact}"
            );
        }
    }

    #[test]
    fn as_many_more_sessions_as_it_says_do_show_the_same_difference() {
        let few = Chance::of_values(&[had_it((10, 20), (6, 20))]);
        assert!(!few.is_unlikely(), "{few:?}");
        let needed = few.sessions_that_would_show_it(40).unwrap();
        let times = needed.div_ceil(40) + 1;
        let many = had_it((10 * times, 20 * times), (6 * times, 20 * times));
        assert!(Chance::of_values(&[many]).is_unlikely(), "{needed}");
        let same = Chance::of_values(&[had_it((5, 20), (5, 20))]);
        assert_eq!(same.sessions_that_would_show_it(40), None);
    }

    #[test]
    fn many_kinds_that_each_ran_on_one_side_differ_though_none_is_common() {
        let versions = |shared: bool| -> Vec<Dealt<String>> {
            (0..40)
                .map(|n| Dealt {
                    is_after: n % 2 == 0,
                    value: if shared {
                        (n / 2 % 5).to_string()
                    } else {
                        (n % 10).to_string()
                    },
                })
                .collect()
        };
        assert!(Chance::of_kinds(&[versions(false)]).is_unlikely());
        assert!(!Chance::of_kinds(&[versions(true)]).is_unlikely());
    }
}
