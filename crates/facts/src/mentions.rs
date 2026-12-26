use std::collections::BTreeSet;

const LETTERS_OF_A_UUID: usize = 36;
const DASHES_OF_A_UUID: [usize; 4] = [8, 13, 18, 23];
const LETTERS_OF_A_LAUNCH: usize = 64;
const BEFORE_THE_ID_OF_A_LAUNCHED_CHAT: &str = "mcp:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub whole: Vec<String>,
    pub inside: Vec<String>,
    pub by_hand: bool,
}

impl Mention {
    fn of(word: &str) -> Option<Mention> {
        let word = word.trim_matches([':', '-', '_', '%']);
        let decoded = percent_decoded(word);
        let inside: Vec<String> = uuids_in(&decoded).map(str::to_owned).collect();
        if inside.is_empty() && !holds_the_id_of_a_launch(&decoded) {
            return None;
        }
        let mut whole = vec![word.to_owned()];
        if decoded != word {
            whole.push(decoded);
        }
        Some(Mention {
            whole,
            inside,
            by_hand: false,
        })
    }

    pub fn chats(&self) -> impl Iterator<Item = String> {
        let inside = self
            .inside
            .iter()
            .flat_map(|id| [id.clone(), in_a_launched_chat(id)]);
        self.whole.iter().cloned().chain(inside)
    }
}

pub fn in_a_launched_chat(id: &str) -> String {
    format!("{BEFORE_THE_ID_OF_A_LAUNCHED_CHAT}{id}")
}

pub fn mentions_in(prompt: &str) -> Vec<Mention> {
    let mut found = read(prompt);
    if found.is_empty() {
        return found;
    }
    let attached = lane::threads_attached_to(prompt).join("\n");
    let typed: BTreeSet<String> = read(&lane::typed_by_hand(prompt))
        .into_iter()
        .chain(read(&attached))
        .flat_map(|mention| mention.whole)
        .collect();
    for mention in &mut found {
        mention.by_hand = mention.whole.iter().any(|id| typed.contains(id));
    }
    found
}

fn read(text: &str) -> Vec<Mention> {
    let mut seen = BTreeSet::new();
    text.split(|letter: char| {
        !(letter.is_ascii_alphanumeric() || matches!(letter, ':' | '-' | '_' | '%'))
    })
    .filter_map(Mention::of)
    .filter(|mention| seen.insert(mention.whole.clone()))
    .collect()
}

pub(crate) fn is_a_uuid(text: &str) -> bool {
    text.len() == LETTERS_OF_A_UUID
        && text
            .bytes()
            .enumerate()
            .all(|(at, byte)| match DASHES_OF_A_UUID.contains(&at) {
                true => byte == b'-',
                false => is_hex(byte),
            })
}

fn is_hex(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'f')
}

pub(crate) fn uuids_in(text: &str) -> impl Iterator<Item = &str> {
    let bytes = text.as_bytes();
    let ends_a_word = |byte: Option<&u8>| !byte.is_some_and(u8::is_ascii_alphanumeric);
    (0..text.len()).filter_map(move |at| {
        let end = at + LETTERS_OF_A_UUID;
        let stands_alone = ends_a_word(at.checked_sub(1).and_then(|at| bytes.get(at)))
            && ends_a_word(bytes.get(end));
        text.get(at..end)
            .filter(|piece| stands_alone && is_a_uuid(piece))
    })
}

fn holds_the_id_of_a_launch(text: &str) -> bool {
    text.split(|letter: char| !letter.is_ascii_alphanumeric())
        .any(|part| part.len() == LETTERS_OF_A_LAUNCH && part.bytes().all(is_hex))
}

pub(crate) fn percent_decoded(text: &str) -> String {
    let mut decoded = Vec::new();
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        let byte = after
            .get(..2)
            .filter(|_| *first == b'%')
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        decoded.push(byte.unwrap_or(*first));
        rest = match byte {
            Some(_) => &after[2..],
            None => after,
        };
    }
    String::from_utf8(decoded).unwrap_or_else(|_| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::mentions_in;

    const ONE: &str = "0a1b2c3d-0000-4000-8000-000000000001";
    const TWO: &str = "0a1b2c3d-0000-4000-8000-000000000002";

    fn ids(prompt: &str) -> Vec<(String, bool)> {
        mentions_in(prompt)
            .into_iter()
            .map(|mention| (mention.whole[0].clone(), mention.by_hand))
            .collect()
    }

    #[test]
    fn an_id_is_read_however_a_person_writes_it() {
        for prompt in [
            ONE.to_owned(),
            format!("Go on from {ONE}, please"),
            format!("Go on from `{ONE}`."),
            format!("[the fold](t3-thread://host/{ONE})"),
            format!("Read ~/projects/a/{ONE}.jsonl"),
        ] {
            assert_eq!(ids(&prompt), [(ONE.to_owned(), true)], "{prompt}");
        }
    }

    #[test]
    fn an_id_in_pasted_text_is_read_and_known_as_pasted() {
        for prompt in [
            format!("2026-01-02T03:04:05Z INFO opened {ONE}"),
            format!("Why?\n\n```\nopened {ONE}\n```"),
            format!("<log>opened {ONE}</log>"),
        ] {
            assert_eq!(ids(&prompt), [(ONE.to_owned(), false)], "{prompt}");
        }
        let both = format!("See {ONE}.\n\n```\n{ONE} {TWO}\n```");
        assert_eq!(
            ids(&both),
            [(ONE.to_owned(), true), (TWO.to_owned(), false)]
        );
    }

    #[test]
    fn what_holds_no_id_names_nothing() {
        for prompt in [
            String::from("Go on from yesterday's session"),
            String::from("a1b2c3d fold #812"),
            format!("x{ONE}"),
            format!("{ONE}0"),
            ONE.replace('-', "_"),
            String::from("é%zz%"),
        ] {
            assert_eq!(ids(&prompt), [], "{prompt}");
        }
    }

    #[test]
    fn a_chat_is_looked_up_as_written_decoded_and_by_the_id_inside() {
        let link = format!("t3-citation://host/mcp%3A{ONE}/message");
        let mentions = mentions_in(&link);
        let chats: Vec<String> = mentions[0].chats().collect();
        let decoded = format!("mcp:{ONE}");
        assert_eq!(
            chats[..3],
            [format!("mcp%3A{ONE}"), decoded, ONE.to_owned()]
        );
        let launched = format!("t3-thread://host/mcp:launch:{}", "a1".repeat(32));
        assert_eq!(mentions_in(&launched).len(), 1);
    }
}
