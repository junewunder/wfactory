const MUTATION: &str = "mutation";
const BEGINS_AN_ESCAPE: char = '\\';
const BLOCK_QUOTE: &str = "\"\"\"";

pub fn is_a_mutation(document: &str) -> bool {
    let mut rest = document;
    let mut depth = 0_usize;
    let mut begins_a_definition = true;
    while let Some(next) = rest.chars().next() {
        let taken = match next {
            '#' => rest.find('\n').unwrap_or(rest.len()),
            '"' => length_of_a_string(rest),
            '{' | '(' | '[' => {
                depth += 1;
                begins_a_definition = false;
                1
            }
            '}' | ')' | ']' => {
                depth = depth.saturating_sub(1);
                begins_a_definition = next == '}' && depth == 0;
                1
            }
            _ if is_in_a_name(next) => {
                let name = name_at_the_start(rest);
                if begins_a_definition && name == MUTATION {
                    return true;
                }
                begins_a_definition = false;
                name.len()
            }
            _ => next.len_utf8(),
        };
        rest = &rest[taken..];
    }
    false
}

pub fn names_a_mutation(text: &str) -> bool {
    let mut after_a_backslash = false;
    text.split_inclusive(|c| !is_in_a_name(c)).any(|piece| {
        let name = name_at_the_start(piece);
        let may_begin_with_an_escape = after_a_backslash;
        after_a_backslash = piece.ends_with(BEGINS_AN_ESCAPE);
        name == MUTATION || (may_begin_with_an_escape && name.ends_with(MUTATION))
    })
}

fn is_in_a_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn name_at_the_start(text: &str) -> &str {
    let end = text.find(|c| !is_in_a_name(c)).unwrap_or(text.len());
    &text[..end]
}

fn length_of_a_string(text: &str) -> usize {
    let quote = if text.starts_with(BLOCK_QUOTE) {
        BLOCK_QUOTE
    } else {
        "\""
    };
    let mut at = quote.len();
    while let Some(next) = text[at..].chars().next() {
        if text[at..].starts_with(quote) {
            return at + quote.len();
        }
        at += next.len_utf8();
        if next == BEGINS_AN_ESCAPE {
            at += text[at..].chars().next().map_or(0, char::len_utf8);
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_definition_that_is_a_mutation_counts() {
        for (document, wanted) in [
            ("mutation { a }", true),
            (
                "\n  mutation Close($id: ID!) { close(id: $id) { id } }",
                true,
            ),
            ("# a query\nmutation{a}", true),
            ("query A { a } mutation B { b }", true),
            ("fragment F on T { a }\nmutation { b }", true),
            ("{ a }", false),
            ("query { mutation }", false),
            ("query mutation { a }", false),
            ("query($a: I = {b: 1}) { a }", false),
            ("# mutation\nquery { a }", false),
            ("query { search(query: \"} mutation {\") { a } }", false),
            ("query { a(b: \"\"\"} \" mutation\"\"\") }", false),
            ("query { a(b: \"\\\"} mutation\") }", false),
            ("", false),
        ] {
            assert_eq!(is_a_mutation(document), wanted, "{document}");
        }
    }
}
