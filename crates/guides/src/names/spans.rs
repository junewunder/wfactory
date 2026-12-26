use std::ops::Range;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};

const CUT_A_PATH_SHORT: [char; 6] = ['*', '?', '<', '{', '$', '\u{2026}'];
const DOTS: &str = "...";
const BEGIN_NO_PATH: [char; 8] = ['-', '/', '~', '$', '@', '<', '{', '#'];

#[derive(Debug, PartialEq, Eq)]
pub enum Written {
    Code(String),
    Link(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct PathNamed {
    pub path: String,
    pub surely_a_path: bool,
}

pub fn written_in(text: &str, part: &Range<usize>) -> Vec<Written> {
    Parser::new_ext(text, Options::ENABLE_TABLES)
        .into_offset_iter()
        .filter(|(_, at)| part.contains(&at.start))
        .filter_map(|(event, _)| match event {
            Event::Code(code) => Some(Written::Code(code.into_string())),
            Event::Start(
                Tag::Link {
                    link_type,
                    dest_url,
                    ..
                }
                | Tag::Image {
                    link_type,
                    dest_url,
                    ..
                },
            ) if link_type != LinkType::Email => Some(Written::Link(dest_url.into_string())),
            _ => None,
        })
        .collect()
}

pub fn path_named(word: &str) -> Option<PathNamed> {
    let word = word.trim_matches(['"', '\'', '(', ')', ',', ';']);
    if word.starts_with(BEGIN_NO_PATH) || word.contains("://") || word.contains('\\') {
        return None;
    }
    let cut = [word.find(CUT_A_PATH_SHORT), word.find(DOTS)];
    let whole = match cut.into_iter().flatten().min() {
        Some(cut) => word[..cut].rsplit_once('/')?.0,
        None => word,
    };
    let path = whole.split(['#']).next().unwrap_or_default();
    let path = path.split("::").next().unwrap_or_default();
    let path = without_line_numbers(path).trim_end_matches([':', '.', ',']);
    let has_a_folder = word.contains('/');
    if path.is_empty() || !(has_a_folder || path.contains('.') || is_named_like_a_file(path)) {
        return None;
    }
    Some(PathNamed {
        path: path.to_owned(),
        surely_a_path: has_a_folder,
    })
}

fn is_named_like_a_file(word: &str) -> bool {
    word.starts_with(|first: char| first.is_ascii_uppercase()) || word.ends_with("file")
}

fn without_line_numbers(path: &str) -> &str {
    let mut path = path;
    while let Some((before, last)) = path.rsplit_once(':') {
        let is_lines = !last.is_empty() && last.chars().all(|it| it.is_ascii_digit() || it == '-');
        if !is_lines {
            break;
        }
        path = before;
    }
    path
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

pub fn is_a_placeholder(word: &str) -> bool {
    !word.contains(|it: char| it.is_ascii_lowercase())
        || word.contains(|it: char| !(it.is_ascii_alphanumeric() || "-_:.@".contains(it)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_inline_code_and_links_are_read_and_not_blocks() {
        let text = "Read [`a.md`](docs/a%20b.md#part), `just\nbuild`.\n\n```sh\ncat gone.md\n```\n\n![](x.png) <a@example.com> plain.md\n";
        assert_eq!(
            written_in(text, &(0..text.len())),
            [
                Written::Link(String::from("docs/a%20b.md#part")),
                Written::Code(String::from("a.md")),
                Written::Code(String::from("just build")),
                Written::Link(String::from("x.png")),
            ]
        );
        assert_eq!(file_linked("docs/a%20b.md#part").unwrap(), "docs/a b.md");
        for outside in ["https://a.example/b", "mailto:a", "#part", "//a.example/b"] {
            assert_eq!(file_linked(outside), None, "{outside}");
        }
    }

    #[test]
    fn a_link_in_a_part_is_read_with_its_target_from_below_the_part() {
        let text = "`a.md`\n\n[b][it]\n\n`c.md`\n\n[it]: d.md\n";
        assert_eq!(
            written_in(text, &(8..16)),
            [Written::Link(String::from("d.md"))]
        );
    }

    #[test]
    fn a_word_is_a_path_up_to_its_first_placeholder_and_a_name_in_code_is_none() {
        for (word, path) in [
            ("src/a.rs:12-14", Some("src/a.rs")),
            ("src/a.rs:12:3,", Some("src/a.rs")),
            ("tests/a.rs::works", Some("tests/a.rs")),
            ("src/**/*.rs", Some("src")),
            ("machines/<name>.mmd", Some("machines")),
            ("app/[id]/page.tsx", Some("app/[id]/page.tsx")),
            ("Makefile", Some("Makefile")),
            ("justfile", Some("justfile")),
            ("a.md#part", Some("a.md")),
            ("wf::Cache", None),
            ("wf", None),
            ("--flag=a/b", None),
            ("~/a/b", None),
            ("/tmp/a", None),
            ("https://a.example/b", None),
            ("*.rs", None),
        ] {
            assert_eq!(
                path_named(word).map(|named| named.path).as_deref(),
                path,
                "{word}"
            );
        }
    }
}
