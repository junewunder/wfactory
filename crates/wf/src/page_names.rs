mod commands;
mod status_section;

use std::path::Path;

use public_api::Api;

const PAGES: &[&str] = &[
    "README.md",
    "docs/harness.md",
    "crates/wf/by-hand.txt",
    ".agents/skills/harness-anything/SKILL.md",
];

fn faults(page: &str, text: &str, api: &Api) -> Vec<String> {
    let factory = commands::factory();
    code_spans(text)
        .iter()
        .filter_map(|phrase| {
            let why = api
                .fault(phrase)
                .or_else(|| commands::fault(&factory, phrase))?;
            Some(format!(
                "{page}: `{phrase}`: {why}. Fix the page or restore the name."
            ))
        })
        .collect()
}

fn code_spans(text: &str) -> Vec<String> {
    paragraphs_outside_fences(text)
        .iter()
        .flat_map(|paragraph| spans_of(paragraph))
        .collect()
}

fn paragraphs_outside_fences(text: &str) -> Vec<String> {
    let mut paragraphs = vec![String::new()];
    let mut fence: Option<&str> = None;
    for line in text.lines().map(str::trim) {
        let marker = ["```", "~~~"]
            .into_iter()
            .find(|marker| line.starts_with(marker));
        match (fence, marker) {
            (None, Some(opened)) => fence = Some(opened),
            (Some(opened), Some(closed)) if opened == closed => fence = None,
            (Some(_), _) => continue,
            (None, None) if !line.is_empty() => {
                if let Some(paragraph) = paragraphs.last_mut() {
                    paragraph.push_str(line);
                    paragraph.push(' ');
                }
                continue;
            }
            (None, None) => {}
        }
        paragraphs.push(String::new());
    }
    paragraphs
}

fn spans_of(paragraph: &str) -> Vec<String> {
    let mut spans = Vec::new();
    let mut rest = paragraph;
    while let Some(start) = rest.find('`') {
        let opened = &rest[start..];
        let inside = opened.trim_start_matches('`');
        let ticks = &opened[..opened.len() - inside.len()];
        rest = inside;
        if let Some((span, after)) = inside.split_once(ticks) {
            spans.push(span.trim().to_owned());
            rest = after;
        }
    }
    spans
}

fn workspace() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
}

#[test]
fn the_pages_name_only_what_wf_has_and_a_page_that_names_more_is_refused() {
    let api = Api::of(&workspace().join("crates"), "wf").unwrap();
    let found: Vec<String> = PAGES
        .iter()
        .flat_map(|page| {
            let text = std::fs::read_to_string(workspace().join(page)).unwrap();
            faults(page, &text, &api)
        })
        .collect();
    assert!(found.is_empty(), "{}", found.join("\n"));
    refuses_what_wf_lacks(&api);
}

fn refuses_what_wf_lacks(api: &Api) {
    for (phrase, why) in [
        ("Factory::operator_jobs", "Factory has no public"),
        ("Hand::operator_job", "Hand has no public"),
        ("cx.gathers", "Cx has no public"),
        ("cx.gathers(&unit)", "Cx has no public"),
        ("wf::Cached", "wf exports no Cached"),
        (
            "report tools --sinse 7d",
            "report tools has no flag --sinse",
        ),
        ("<factory> reports tools", "no subcommand reports"),
        ("wf harness-anyting", "no subcommand harness-anyting"),
        ("wf setup --everthing", "setup has no flag --everthing"),
        ("wf trust --yes", "trust has no flag --yes"),
        ("<factory> trust", "no subcommand trust"),
        ("job rooms", "job has no subcommand rooms"),
    ] {
        let found = faults("page.md", &format!("Use `{phrase}` here."), api);
        assert_eq!(found.len(), 1, "{phrase}: {found:?}");
        assert!(
            found[0].starts_with(&format!("page.md: `{phrase}`: ")) && found[0].contains(why),
            "{found:?}"
        );
        assert!(
            found[0].ends_with("Fix the page or restore the name."),
            "{found:?}"
        );
    }
}

const NAMES_THE_CODES: &str = "`wf::COULD_NOT_RUN`";

fn codes_beside_their_name(text: &str) -> Vec<i32> {
    text.lines()
        .filter(|line| line.contains(NAMES_THE_CODES))
        .flat_map(|line| line.split(|c: char| !c.is_ascii_digit()))
        .filter_map(|digits| digits.parse().ok())
        .collect()
}

#[test]
fn the_guide_names_exactly_the_exit_codes_that_say_a_check_could_not_run() {
    let guide = std::fs::read_to_string(workspace().join("docs/harness.md")).unwrap();
    assert_eq!(
        codes_beside_their_name(&guide),
        crate::COULD_NOT_RUN,
        "docs/harness.md must list the codes of COULD_NOT_RUN in crates/lane/src/check.rs, in that order, on the one line that names {NAMES_THE_CODES}, with no other number there"
    );
}

#[test]
fn only_inline_code_is_read_even_when_it_wraps() {
    assert_eq!(
        code_spans(
            "A `report\n  tools` and ``a`b``.\n\n```rust\nlet x = `Hand::none`;\n```\nA stray ` tick.\n\n`up`"
        ),
        ["report tools", "a`b", "up"]
    );
}
