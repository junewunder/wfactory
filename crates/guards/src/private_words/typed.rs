use crate::sent_out::{Call, text_it_writes};

const OPENS: &str = "$(";
const GIVES_TEXT: &str = "<<";

pub fn texts_written(call: &Call) -> impl Iterator<Item = String> {
    call.ran.iter().filter_map(text_it_writes)
}

pub fn without_commands(typed: &str) -> String {
    let mut left = String::with_capacity(typed.len());
    let mut rest = typed;
    while let Some(at) = rest.find(OPENS) {
        left.push_str(&rest[..at]);
        let command = &rest[at..];
        let whole = &command[..end_of(command)];
        let first_line = whole.split('\n').next().unwrap_or_default();
        let blanked = if first_line.contains(GIVES_TEXT) {
            first_line
        } else {
            whole
        };
        left.extend(blanked.chars().filter(|letter| *letter == '\n'));
        left.push(' ');
        rest = &command[blanked.len()..];
    }
    left + rest
}

fn end_of(command: &str) -> usize {
    let mut open = 0_usize;
    for (at, letter) in command.char_indices() {
        match letter {
            '(' => open += 1,
            ')' if open <= 1 => return at + 1,
            ')' => open -= 1,
            _ => {}
        }
    }
    command.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_of_a_substitution_are_left_out_and_the_text_it_is_given_stays() {
        for (typed, left) in [
            ("a $(cat /b/c) d", "a   d"),
            ("$(cat $(ls /b)) d", "  d"),
            ("$(cat <<'EOF'\nsee /b\nEOF\n)", " \nsee /b\nEOF\n)"),
            ("$(cat \\\n/b)c", "\n c"),
            ("costs $5 (or 6)", "costs $5 (or 6)"),
        ] {
            assert_eq!(without_commands(typed), left, "{typed}");
        }
    }
}
