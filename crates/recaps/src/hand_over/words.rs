use std::fmt;

use crate::recap::counted;

pub const MOST_WORDS: usize = 600;
pub const MOST_WORDS_OF_A_NOTE: usize = 150;
const LETTERS_A_WORD: usize = 16;
const CUT_SHORT: &str = "(cut short: there was more than fits)";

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

pub fn few(line: &str, most: usize) -> String {
    let words: Vec<&str> = line.split_whitespace().collect();
    let longest = most.saturating_mul(LETTERS_A_WORD);
    let mut letters = 0;
    let fit = words
        .iter()
        .take(most)
        .take_while(|word| {
            letters += word.chars().count() + 1;
            letters <= longest
        })
        .count();
    if fit == words.len() {
        return words.join(" ");
    }
    if fit == 0 {
        let start: String = line.chars().take(longest).collect();
        return format!("{start}… (cut)");
    }
    let more = counted((words.len() - fit) as u64, "more word");
    format!("{}… (+{more})", words[..fit].join(" "))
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
        if count(&text) <= MOST_WORDS {
            return text;
        }
    }
    while count(&lines.join("\n")) + count(CUT_SHORT) > MOST_WORDS && lines.pop().is_some() {}
    lines.push(CUT_SHORT.to_owned());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{CUT_SHORT, MOST_WORDS, count, few, within_the_limit};

    #[test]
    fn what_is_cut_says_how_many_words_are_missing() {
        assert_eq!(few("fold the\n paper", 3), "fold the paper");
        assert_eq!(few("fold the paper now", 2), "fold the… (+2 more words)");
        let one_long_word = "a".repeat(500);
        assert!(few(&one_long_word, 3).chars().count() < 60);
    }

    #[test]
    fn a_text_that_fits_at_no_size_is_still_within_the_limit_and_says_so() {
        let text = within_the_limit(|_| vec![String::from("five words on a line"); 900]);
        assert!(count(&text) <= MOST_WORDS);
        assert!(text.ends_with(CUT_SHORT));
    }
}
