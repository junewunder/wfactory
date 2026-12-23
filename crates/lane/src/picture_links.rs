use std::sync::LazyLock;

use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use regex::Regex;

pub(crate) const KEPT_SCHEME: &str = "wf-picture:";
pub(crate) const SERVED_FROM: [&str; 2] = [
    "private-user-images.githubusercontent.com",
    "user-images.githubusercontent.com",
];
const UPLOADED_TO: &str = "github.com";
const WORDS_EACH_SIDE: usize = 80;
const SLUG_CHARS: usize = 40;
const GITHUBS_OWN_ALT: &str = "image";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Linked {
    pub(crate) address: String,
    pub(crate) words: String,
    pub(crate) slug: String,
}

#[derive(Debug)]
enum Piece {
    Words(String),
    Picture { address: String, alt: String },
}

fn pattern(text: &'static str) -> Option<Regex> {
    Regex::new(text).ok()
}

static COMMENT: LazyLock<Option<Regex>> = LazyLock::new(|| pattern(r"(?s)<!--.*?(?:-->|$)"));
static TAG: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r#"(?s)</?[A-Za-z](?:"[^"]*"|'[^']*'|[^'">])*>"#));
static ATTRIBUTE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    pattern(r#"(?s)([^\s=/>"'<]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?"#)
});
static UPLOAD_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"));

fn unescaped(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn pieces_of_html(html: &str) -> Vec<Piece> {
    let (Some(comment), Some(tags)) = (COMMENT.as_ref(), TAG.as_ref()) else {
        return Vec::new();
    };
    let html = comment.replace_all(html, " ");
    let mut pieces = Vec::new();
    let mut read_to = 0;
    for tag in tags.find_iter(&html) {
        pieces.push(Piece::Words(unescaped(&html[read_to..tag.start()])));
        read_to = tag.end();
        pieces.push(picture_in_tag(tag.as_str()).unwrap_or(Piece::Words(String::from(" "))));
    }
    pieces.push(Piece::Words(unescaped(&html[read_to..])));
    pieces
}

fn picture_in_tag(tag: &str) -> Option<Piece> {
    let mut attributes = ATTRIBUTE.as_ref()?.captures_iter(tag);
    if !attributes.next()?[1].eq_ignore_ascii_case("img") {
        return None;
    }
    let (mut address, mut alt) = (None, String::new());
    for attribute in attributes {
        let value = (2..=4)
            .find_map(|group| attribute.get(group))
            .map_or_else(String::new, |value| unescaped(value.as_str()));
        match attribute[1].to_ascii_lowercase().as_str() {
            "src" if address.is_none() => address = Some(value),
            "alt" => alt = value,
            _ => {}
        }
    }
    Some(Piece::Picture {
        address: address?,
        alt,
    })
}

fn pieces_of_markdown(text: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut pictures: Vec<(String, String)> = Vec::new();
    let mut html = String::new();
    for event in Parser::new(text) {
        match event {
            Event::Start(Tag::Image { dest_url, .. }) => {
                pictures.push((dest_url.into_string(), String::new()));
            }
            Event::End(TagEnd::Image) => {
                if let Some((address, alt)) = pictures.pop() {
                    pieces.push(Piece::Picture { address, alt });
                }
            }
            Event::Text(words) | Event::Code(words) => match pictures.last_mut() {
                Some((_, alt)) => alt.push_str(&words),
                None => pieces.push(Piece::Words(words.into_string())),
            },
            Event::Html(part) => html.push_str(&part),
            Event::End(TagEnd::HtmlBlock) => {
                pieces.extend(pieces_of_html(&std::mem::take(&mut html)));
            }
            Event::InlineHtml(tag) => pieces.extend(pieces_of_html(&tag)),
            Event::SoftBreak | Event::HardBreak | Event::End(_) => {
                pieces.push(Piece::Words(String::from(" ")));
            }
            _ => {}
        }
    }
    pieces
}

fn one_line(text: &str) -> String {
    text.replace(|c: char| c.is_control() || c == '`', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn last_words(text: &str, most: usize) -> &str {
    let from = text.len().saturating_sub(most);
    if from == 0 {
        return text;
    }
    let tail = &text[text.ceil_char_boundary(from)..];
    tail.split_once(' ').map_or(tail, |(_, whole)| whole)
}

fn first_words(text: &str, most: usize) -> &str {
    if text.len() <= most {
        return text;
    }
    let head = &text[..text.floor_char_boundary(most)];
    head.rsplit_once(' ').map_or(head, |(whole, _)| whole)
}

fn slug_of(text: &str) -> String {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn words_between(pieces: &[Piece]) -> String {
    let words: String = pieces
        .iter()
        .map(|piece| match piece {
            Piece::Words(words) => words.as_str(),
            Piece::Picture { .. } => " ",
        })
        .collect();
    one_line(&words)
}

pub(crate) fn pictures_linked_in(text: &str) -> Vec<Linked> {
    let pieces = pieces_of_markdown(text);
    let at: Vec<usize> = pieces
        .iter()
        .enumerate()
        .filter(|(_, piece)| matches!(piece, Piece::Picture { .. }))
        .map(|(at, _)| at)
        .collect();
    let mut linked = Vec::new();
    for (nth, here) in at.iter().copied().enumerate() {
        let Piece::Picture { address, alt } = &pieces[here] else {
            continue;
        };
        let since = nth.checked_sub(1).map_or(0, |before| at[before] + 1);
        let until = at.get(nth + 1).copied().unwrap_or(pieces.len());
        let before = words_between(&pieces[since..here]);
        let after = words_between(&pieces[here + 1..until]);
        let before = last_words(&before, WORDS_EACH_SIDE);
        let after = first_words(&after, WORDS_EACH_SIDE);
        let alt = one_line(alt);
        let alt = Some(first_words(&alt, WORDS_EACH_SIDE))
            .filter(|alt| !alt.is_empty() && !alt.eq_ignore_ascii_case(GITHUBS_OWN_ALT));
        let shown = format!("{before} [{}] {after}", alt.unwrap_or("picture"));
        let slug = match alt {
            Some(alt) => first_words(&slug_of(alt), SLUG_CHARS).to_owned(),
            None if before.is_empty() => first_words(&slug_of(after), SLUG_CHARS).to_owned(),
            None => last_words(&slug_of(before), SLUG_CHARS).to_owned(),
        };
        linked.push(Linked {
            address: address.clone(),
            words: shown.trim().to_owned(),
            slug: slug.replace(' ', "-"),
        });
    }
    linked
}

fn host_and_path(address: &str) -> Option<(&str, &str)> {
    let plain = |c: char| c.is_ascii_graphic() && !matches!(c, '"' | '\\');
    if !address.chars().all(plain) {
        return None;
    }
    let (host, rest) = address.strip_prefix("https://")?.split_once('/')?;
    Some((host, rest.split(['?', '#']).next().unwrap_or_default()))
}

pub(crate) fn is_served_by_github(address: &str) -> bool {
    host_and_path(address).is_some_and(|(host, _)| SERVED_FROM.contains(&host))
}

pub(crate) fn upload_id(address: &str) -> Option<String> {
    let (host, path) = host_and_path(address)?;
    let steps: Vec<&str> = path.split('/').collect();
    let uploaded = match steps.as_slice() {
        ["user-attachments", "assets", _] | [_, _, "assets", _, _] => host == UPLOADED_TO,
        _ => false,
    };
    if !uploaded && !SERVED_FROM.contains(&host) {
        return None;
    }
    let id = UPLOAD_ID.as_ref()?.find(steps.last()?)?;
    Some(id.as_str().to_ascii_lowercase())
}

pub(crate) fn addresses_in_html(html: &str) -> Vec<String> {
    pieces_of_html(html)
        .into_iter()
        .filter_map(|piece| match piece {
            Piece::Picture { address, .. } => Some(address),
            Piece::Words(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{addresses_in_html, is_served_by_github, pictures_linked_in, upload_id};

    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

    fn addresses(text: &str) -> Vec<String> {
        pictures_linked_in(text)
            .into_iter()
            .map(|linked| linked.address)
            .collect()
    }

    #[test]
    fn a_picture_is_found_as_markdown_as_a_reference_and_as_html_on_one_line_or_several() {
        let text = "![a](https://x.test/1)\n\n![b][far]\n\ntext <img width=\"3\" src='https://x.test/3?a=1&amp;b=2'> on\n\n<p>\n<img alt=\"a > b\"\n  SRC=https://x.test/4>\n</p>\n\n[far]: https://x.test/2\n";
        assert_eq!(
            addresses(text),
            [
                "https://x.test/1",
                "https://x.test/2",
                "https://x.test/3?a=1&b=2",
                "https://x.test/4"
            ]
        );
    }

    #[test]
    fn a_picture_shown_as_code_or_commented_out_or_only_named_in_an_attribute_is_none() {
        for text in [
            "`![a](https://x.test/1)`",
            "```\n![a](https://x.test/1)\n<img src=\"https://x.test/1\">\n```",
            "<!-- <img src=\"https://x.test/1\"> -->",
            "<!--\n![a](https://x.test/1)\n\n<img src=\"https://x.test/1\">\n-->",
            "<img data-src=\"https://x.test/1\" alt=\" src=https://x.test/1\">",
            "[a](https://x.test/1)",
        ] {
            assert_eq!(addresses(text), [""; 0], "{text}");
        }
    }

    #[test]
    fn each_picture_has_the_words_around_it_up_to_the_next_picture() {
        let text = "Open the settings.\n\n![image](https://x.test/1)\nThe *Save* button is cut off.\n\n![The `menu`, open](https://x.test/2)";
        let linked = pictures_linked_in(text);
        assert_eq!(
            linked[0].words,
            "Open the settings. [picture] The Save button is cut off."
        );
        assert_eq!(linked[0].slug, "open-the-settings");
        assert_eq!(
            linked[1].words,
            "The Save button is cut off. [The menu, open]"
        );
        assert_eq!(linked[1].slug, "the-menu-open");
    }

    #[test]
    fn long_words_are_cut_between_words_and_inside_no_character() {
        let around = "été ".repeat(60);
        let linked = pictures_linked_in(&format!("{around}![](https://x.test/1){around}"));
        assert!(linked[0].words.len() < 200, "{}", linked[0].words);
        assert!(linked[0].words.starts_with("été "), "{}", linked[0].words);
        assert!(linked[0].slug.len() <= 40, "{}", linked[0].slug);
    }

    #[test]
    fn only_an_upload_on_githubs_own_hosts_has_an_id() {
        for address in [
            format!("https://github.com/user-attachments/assets/{ID}"),
            format!("https://github.com/o/r/assets/12/{}", ID.to_uppercase()),
            format!("https://private-user-images.githubusercontent.com/1/2-{ID}.png?jwt=a.b"),
            format!("https://user-images.githubusercontent.com/1/2-{ID}.png"),
        ] {
            assert_eq!(upload_id(&address).as_deref(), Some(ID), "{address}");
        }
        for address in [
            format!("http://github.com/user-attachments/assets/{ID}"),
            format!("https://github.com@x.test/user-attachments/assets/{ID}"),
            format!("https://github.com.x.test/user-attachments/assets/{ID}"),
            format!("https://github.com:444/user-attachments/assets/{ID}"),
            format!("https://x.test/user-attachments/assets/{ID}"),
            format!("https://x.test/?https://github.com/user-attachments/assets/{ID}"),
            format!("https://github.com/o/r/{ID}"),
            format!("https://user-images.githubusercontent.com/1/a.png?{ID}"),
            format!("https://user-images.githubusercontent.com\\@x.test/{ID}"),
            String::from("https://github.com/user-attachments/assets/latest"),
        ] {
            assert_eq!(upload_id(&address), None, "{address}");
        }
        assert!(!is_served_by_github(&format!(
            "https://github.com/user-attachments/assets/{ID}"
        )));
    }

    #[test]
    fn the_rendered_text_gives_its_pictures_addresses_unescaped() {
        let html = "<p>a <a href=\"https://x.test/link\"><img src=\"https://x.test/1?a=1&amp;b=2\" alt=\"image\" style=\"max-width: 100%;\"></a></p><pre>&lt;img src=\"https://x.test/2\"&gt;</pre>";
        assert_eq!(addresses_in_html(html), ["https://x.test/1?a=1&b=2"]);
    }
}
