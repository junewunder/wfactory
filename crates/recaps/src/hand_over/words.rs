use std::fmt;

use crate::recap::counted;

pub const MOST_WORDS_OF_A_HAND_OVER: usize = 600;
pub const MOST_WORDS_OF_A_NOTE: usize = 150;
const LETTERS_A_WORD: usize = 16;
const LINK_LEFT_OUT: &str = "(a link left out)";
const CUT_SHORT: &str = "(cut short: there was more than fits)";

pub struct Piece {
    pub text: String,
    pub explains_a_link: bool,
}

impl Piece {
    pub fn word(word: &str) -> Piece {
        Piece {
            text: word.to_owned(),
            explains_a_link: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Room {
    pub messages: usize,
    pub words_of_a_message: usize,
    pub items: usize,
    pub words_of_an_item: usize,
    pub places: usize,
}

const fn room(messages: usize, words_of_a_message: usize, items: usize, places: usize) -> Room {
    Room {
        messages,
        words_of_a_message,
        items,
        words_of_an_item: words_of_a_message / 2,
        places,
    }
}

const LESS_AND_LESS: [Room; 7] = [
    room(10, 120, 10, 3),
    room(8, 80, 8, 3),
    room(6, 60, 6, 3),
    room(4, 40, 5, 3),
    room(3, 30, 3, 2),
    room(2, 24, 2, 2),
    room(2, 16, 1, 1),
];

pub fn count(text: &str) -> usize {
    text.split_whitespace().count()
}

fn fits(text: &str, words: usize, letters: usize) -> bool {
    count(text) <= words && text.chars().count() <= letters
}

pub fn whole(text: &str, most: usize) -> Option<&str> {
    fits(text, most, most.saturating_mul(LETTERS_A_WORD)).then_some(text)
}

pub fn few(line: &str, most: usize) -> String {
    let words: Vec<Piece> = line.split_whitespace().map(Piece::word).collect();
    few_of(&words, most)
}

pub fn few_of(pieces: &[Piece], most: usize) -> String {
    let longest = most.saturating_mul(LETTERS_A_WORD);
    let (mut words, mut letters) = (most, longest);
    let mut told: Vec<&str> = Vec::new();
    for (nth, piece) in pieces.iter().enumerate() {
        let text = match piece {
            piece if fits(&piece.text, words, letters) => piece.text.as_str(),
            piece if piece.explains_a_link && fits(LINK_LEFT_OUT, words, letters) => LINK_LEFT_OUT,
            piece if told.is_empty() => {
                let start: String = piece.text.chars().take(longest).collect();
                return format!("{start}… (cut)");
            }
            _ => {
                let more: usize = pieces[nth..].iter().map(|piece| count(&piece.text)).sum();
                let more = counted(more as u64, "more word");
                return format!("{}… (+{more})", told.join(" "));
            }
        };
        words -= count(text);
        letters = letters.saturating_sub(text.chars().count() + 1);
        told.push(text);
    }
    told.join(" ")
}

pub fn items<T: fmt::Display>(
    lines: &mut Vec<String>,
    all: &[T],
    left_out_before: u64,
    room: Room,
) {
    let shown = all.iter().take(room.items);
    lines
        .extend(shown.map(|item| format!("  - {}", few(&item.to_string(), room.words_of_an_item))));
    let more = all.len().saturating_sub(room.items) as u64 + left_out_before;
    if more > 0 {
        lines.push(format!("  - and {more} more"));
    }
}

pub fn within_the_limit(lines_in: impl Fn(Room) -> Vec<String>) -> String {
    let mut lines = Vec::new();
    for room in LESS_AND_LESS {
        lines = lines_in(room);
        let text = lines.join("\n");
        if count(&text) <= MOST_WORDS_OF_A_HAND_OVER {
            return text;
        }
    }
    while count(&lines.join("\n")) + count(CUT_SHORT) > MOST_WORDS_OF_A_HAND_OVER
        && lines.pop().is_some()
    {}
    lines.push(CUT_SHORT.to_owned());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{
        CUT_SHORT, MOST_WORDS_OF_A_HAND_OVER, Piece, count, few, few_of, within_the_limit,
    };

    #[test]
    fn what_is_cut_says_how_many_words_are_missing() {
        assert_eq!(few("fold the\n paper", 3), "fold the paper");
        assert_eq!(few("fold the paper now", 2), "fold the… (+2 more words)");
        let one_long_word = "a".repeat(500);
        assert!(few(&one_long_word, 3).chars().count() < 60);
    }

    #[test]
    fn a_link_stays_with_its_whole_explanation_or_goes_with_it() {
        let link = Piece {
            text: String::from("app://1 [the session that folds]"),
            explains_a_link: true,
        };
        let pieces = [
            Piece::word("see"),
            link,
            Piece::word("and"),
            Piece::word("fold"),
        ];
        for (most, told) in [
            (8, "see app://1 [the session that folds] and fold"),
            (6, "see app://1 [the session that folds]… (+2 more words)"),
            (5, "see (a link left out)… (+2 more words)"),
            (4, "see… (+7 more words)"),
        ] {
            assert_eq!(few_of(&pieces, most), told);
        }
    }

    #[test]
    fn a_text_that_fits_at_no_size_is_still_within_the_limit_and_says_so() {
        let text = within_the_limit(|_| vec![String::from("five words on a line"); 900]);
        assert!(count(&text) <= MOST_WORDS_OF_A_HAND_OVER);
        assert!(text.ends_with(CUT_SHORT));
    }
}
