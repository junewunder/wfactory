const ADJECTIVES: [&str; 24] = [
    "amber", "brisk", "calm", "dusty", "early", "faint", "gentle", "hollow", "icy", "jolly",
    "keen", "loud", "mellow", "narrow", "olive", "pale", "quiet", "rough", "silver", "tidy",
    "upper", "vivid", "warm", "young",
];

const NOUNS: [&str; 24] = [
    "anchor", "basket", "candle", "drum", "engine", "ferry", "garden", "harbor", "inkwell",
    "jacket", "kettle", "ladder", "meadow", "needle", "orchard", "pillow", "quarry", "ribbon",
    "saddle", "tunnel", "umbrella", "valley", "window", "yard",
];

pub(crate) struct Random(u64);

impl Random {
    pub(crate) fn seeded(seed: u64) -> Random {
        Random(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    pub(crate) fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    pub(crate) fn shuffle<T>(&mut self, items: &mut [T]) {
        for last in (1..items.len()).rev() {
            items.swap(last, self.below(last + 1));
        }
    }
}

pub(crate) struct Names {
    shuffled: Vec<(&'static str, &'static str)>,
    given: usize,
}

impl Names {
    pub(crate) fn shuffled_by(random: &mut Random) -> Names {
        let mut shuffled: Vec<_> = ADJECTIVES
            .iter()
            .flat_map(|adjective| NOUNS.iter().map(move |noun| (*adjective, *noun)))
            .collect();
        random.shuffle(&mut shuffled);
        Names { shuffled, given: 0 }
    }

    pub(crate) fn next(&mut self) -> String {
        let (adjective, noun) = self.shuffled[self.given % self.shuffled.len()];
        let round = self.given / self.shuffled.len();
        self.given += 1;
        if round == 0 {
            format!("{adjective}-{noun}")
        } else {
            format!("{adjective}-{noun}-{}", round + 1)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{ADJECTIVES, NOUNS, Names, Random};

    #[test]
    fn no_name_is_given_twice_even_after_every_pair_of_words_is_used() {
        let mut names = Names::shuffled_by(&mut Random::seeded(1));
        let asked = ADJECTIVES.len() * NOUNS.len() * 2 + 1;
        let given: BTreeSet<String> = (0..asked).map(|_| names.next()).collect();
        assert_eq!(given.len(), asked);
    }
}
