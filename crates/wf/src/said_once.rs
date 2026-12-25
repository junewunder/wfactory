pub fn said_once(outcome: &str, note: &str) -> String {
    let words = in_words(outcome);
    let repeats = note
        .strip_prefix(words.as_str())
        .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric));
    if repeats {
        note.to_owned()
    } else {
        format!("{outcome}: {note}")
    }
}

pub fn in_words(outcome: &str) -> String {
    match outcome {
        "cant" => String::from("can't"),
        outcome => outcome.replace('_', " "),
    }
}

#[cfg(test)]
mod tests {
    use super::said_once;

    #[test]
    fn an_outcome_its_note_begins_with_is_said_once() {
        for (outcome, note, said) in [
            ("landed", "landed 083fad1", "landed 083fad1"),
            (
                "handed_off",
                "handed off candidate 1 at 083fad1",
                "handed off candidate 1 at 083fad1",
            ),
            (
                "cant",
                "can't: 3 rounds did not pass",
                "can't: 3 rounds did not pass",
            ),
            ("needs", "needs: which one?", "needs: which one?"),
            (
                "set_aside",
                "set aside: closed by hand",
                "set aside: closed by hand",
            ),
            (
                "cant",
                "tracker show 4 says why",
                "cant: tracker show 4 says why",
            ),
            (
                "needs",
                "needsomething is missing",
                "needs: needsomething is missing",
            ),
        ] {
            assert_eq!(said_once(outcome, note), said);
        }
    }
}
