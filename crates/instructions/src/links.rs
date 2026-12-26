use pulldown_cmark::{Event, LinkType, Parser, Tag};

pub fn files_linked_in(text: &str) -> Vec<String> {
    Parser::new(text)
        .filter_map(|event| match event {
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) if link_type != LinkType::Email => file_linked(&dest_url),
            _ => None,
        })
        .collect()
}

pub fn file_linked(target: &str) -> Option<String> {
    let has_a_scheme = target.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|first: char| first.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|it| it.is_ascii_alphanumeric() || "+-.".contains(it))
    });
    let path = target.split(['#', '?']).next().unwrap_or_default();
    (!has_a_scheme && !path.is_empty() && !path.starts_with("//")).then(|| decoded(path))
}

fn decoded(path: &str) -> String {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        let code = after
            .get(..2)
            .filter(|code| *first == b'%' && code.iter().all(u8::is_ascii_hexdigit))
            .and_then(|code| std::str::from_utf8(code).ok())
            .and_then(|code| u8::from_str_radix(code, 16).ok());
        match code {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{file_linked, files_linked_in};

    #[test]
    fn only_a_link_to_a_file_names_one() {
        assert_eq!(file_linked("docs/a%20b.md#part").unwrap(), "docs/a b.md");
        for outside in ["https://a.example/b", "mailto:a", "#part", "//a.example/b"] {
            assert_eq!(file_linked(outside), None, "{outside}");
        }
        let text = "[a](docs/a%20b.md#part) [b][it] ![](x.png) <a@example.com> `[c](c.md)`\n\n[it]: d.md\n";
        assert_eq!(files_linked_in(text), ["docs/a b.md", "d.md"]);
    }
}
