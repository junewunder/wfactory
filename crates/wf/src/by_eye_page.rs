use std::path::{Path, PathBuf};

use anyhow::Context;
use lane::{
    AttachedPicture, NeededByEye, NeededChecks, SaidByAPerson, SeenOnTheseFiles, TakenWhen,
};

use crate::html_page::{Html, replace_whole};

const HEAD: &str = concat!(
    "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n",
    "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; media-src data:; style-src 'unsafe-inline'\">\n",
    "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
    "<meta name=\"color-scheme\" content=\"light dark\">\n<style>\n",
    include_str!("status/page.css"),
    include_str!("by_eye_page.css"),
    "</style>\n<title>"
);
const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const OLDER: &str = "Older than the files: a file under the check's paths changed after this was attached, so it may not show the change as it is now.";

fn base64(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let held = three
            .iter()
            .chain(&[0; 2])
            .take(3)
            .fold(0_usize, |held, byte| held << 8 | usize::from(*byte));
        for place in 0..4 {
            text.push(if place <= three.len() {
                char::from(DIGITS[held >> (18 - 6 * place) & 0b11_1111])
            } else {
                '='
            });
        }
    }
    text
}

fn picture(html: &mut Html, picture: &AttachedPicture) {
    html.markup("<figure><figcaption>").text(&picture.shows);
    if picture.older_than_the_files {
        html.markup("<p class=\"down\">").text(OLDER).markup("</p>");
    }
    html.markup("</figcaption>");
    match std::fs::read(&picture.file) {
        Ok(bytes) => {
            html.markup(if picture.is_a_recording() {
                "<video controls src=\"data:"
            } else {
                "<img alt=\"\" src=\"data:"
            })
            .markup(picture.media_type())
            .markup(";base64,");
            html.0.push_str(&base64(&bytes));
            html.markup(if picture.is_a_recording() {
                "\"></video>"
            } else {
                "\">"
            });
        }
        Err(error) => {
            html.quiet(&format!(
                "{} cannot be read: {error}",
                picture.file.display()
            ));
        }
    }
    html.markup("</figure>");
}

fn side(html: &mut Html, title: &'static str, check: &NeededByEye, taken: TakenWhen) {
    html.markup("<div><h3>").markup(title).markup("</h3>");
    let mut any = false;
    for attached in check.pictures_from(taken) {
        any = true;
        picture(html, attached);
    }
    if !any {
        html.quiet("No picture is attached.");
    }
    html.markup("</div>\n");
}

fn section(html: &mut Html, check: &NeededByEye) {
    html.markup("<section><h2>")
        .text(&check.check)
        .markup("</h2>\n<p>To do: ")
        .text(&check.do_this)
        .markup("</p>\n<p class=\"title\">To be seen: ")
        .text(&check.should_see)
        .markup("</p>\n");
    let answered = |how: &str, person: &SaidByAPerson| {
        format!(
            "A person saw at {} that it is {how}: {}",
            person.at, person.said
        )
    };
    html.quiet(&match &check.on_these_files {
        SeenOnTheseFiles::WaitsForAPerson => String::from("Waits for a person."),
        SeenOnTheseFiles::AsItShouldBe(person) => answered("as it should be", person),
        SeenOnTheseFiles::NotAsItShouldBe(person) => answered("not as it should be", person),
    });
    html.markup("\n<div class=\"beside\">\n");
    side(html, "Before", check, TakenWhen::Before);
    side(html, "After", check, TakenWhen::After);
    html.markup("</div></section>\n");
}

fn html_of(needed: &NeededChecks) -> String {
    let mut html = Html::default();
    html.markup(HEAD)
        .markup("What a person must look at</title>\n</head>\n<body>\n<main>\n")
        .markup("<h1>What a person must look at</h1>\n");
    if needed.by_eye.is_empty() {
        html.quiet("The change calls for no check that only a person can do.");
    }
    for check in &needed.by_eye {
        section(&mut html, check);
    }
    html.markup("</main>\n</body>\n</html>\n");
    html.0
}

pub(crate) fn write(needed: &NeededChecks, to: &Path) -> anyhow::Result<PathBuf> {
    replace_whole(to, &html_of(needed))
        .and_then(std::path::absolute)
        .with_context(|| format!("cannot write the page to {}", to.display()))
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn bytes_are_written_in_base64_with_the_end_filled_up() {
        for (bytes, text) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foobar", "Zm9vYmFy"),
            (b"\xfb\xff\xfe", "+//+"),
        ] {
            assert_eq!(base64(bytes), text);
        }
    }
}
