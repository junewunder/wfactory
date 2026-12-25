use clap::Command;
use pulldown_cmark::{Event, HeadingLevel, Parser, Tag, TagEnd};

use super::{commands, workspace};

const HEADING: &str = "Status";
const NOT_BUILT: &str = "Not built yet:";
const ISSUES: &str = "https://github.com/junewunder/wfactory/issues/";
const TREES: &str = "https://github.com/junewunder/wfactory/tree/";

#[derive(Default)]
struct Item {
    text: String,
    links_to_an_issue: bool,
}

fn after_block<'a, 'b>(
    events: &'b [Event<'a>],
    start: &Tag<'_>,
    says: &str,
) -> Option<&'b [Event<'a>]> {
    let end = Event::End(start.to_end());
    events.iter().enumerate().find_map(|(at, event)| {
        if !matches!(event, Event::Start(tag) if tag == start) {
            return None;
        }
        let (block, rest) = events[at..].split_at(events[at..].iter().position(|e| *e == end)?);
        (block.iter().filter_map(words).collect::<String>() == says).then_some(&rest[1..])
    })
}

fn section<'a, 'b>(events: &'b [Event<'a>]) -> Option<&'b [Event<'a>]> {
    let heading = Tag::Heading {
        level: HeadingLevel::H2,
        id: None,
        classes: Vec::new(),
        attrs: Vec::new(),
    };
    let after = after_block(events, &heading, HEADING)?;
    let end = after.iter().position(|event| {
        matches!(event, Event::Start(Tag::Heading { level, .. }) if *level <= HeadingLevel::H2)
    });
    Some(&after[..end.unwrap_or(after.len())])
}

fn words<'b>(event: &'b Event<'_>) -> Option<&'b str> {
    match event {
        Event::Text(text) | Event::Code(text) => Some(text),
        Event::SoftBreak | Event::HardBreak => Some(" "),
        _ => None,
    }
}

fn not_built(section: &[Event<'_>]) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut lists = 0;
    for event in after_block(section, &Tag::Paragraph, NOT_BUILT).unwrap_or_default() {
        match event {
            Event::Start(Tag::List(_)) => lists += 1,
            Event::End(TagEnd::List(_)) => lists -= 1,
            Event::Start(Tag::HtmlBlock) | Event::Html(_) | Event::End(TagEnd::HtmlBlock) => {}
            _ if lists == 0 => break,
            Event::Start(Tag::Item) => {
                open.push(items.len());
                items.push(Item::default());
            }
            Event::End(TagEnd::Item) => {
                open.pop();
            }
            inside => {
                if let Some(item) = open.last().and_then(|&at| items.get_mut(at)) {
                    item.text.push_str(words(inside).unwrap_or_default());
                    item.links_to_an_issue |= matches!(
                        inside,
                        Event::Start(Tag::Link { dest_url, .. }) if is_an_issue(dest_url)
                    );
                }
            }
        }
    }
    items
}

fn is_an_issue(target: &str) -> bool {
    target.strip_prefix(ISSUES).is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|digit| digit.is_ascii_digit())
    })
}

fn code_outside_tree_links<'b>(section: &'b [Event<'_>]) -> Vec<&'b str> {
    let mut in_tree_link = false;
    let mut spans = Vec::new();
    for event in section {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => in_tree_link = dest_url.starts_with(TREES),
            Event::End(TagEnd::Link) => in_tree_link = false,
            Event::Code(span) if !in_tree_link => spans.push(span.trim()),
            _ => {}
        }
    }
    spans
}

fn command_fault(factory: &Command, span: &str) -> Option<String> {
    if span.split_whitespace().next() == Some(commands::FACTORY) {
        commands::fault(factory, span)
    } else {
        commands::fault(factory, &format!("{} {span}", commands::FACTORY))
    }
}

fn faults(readme: &str, factory: &Command) -> Vec<String> {
    let events: Vec<Event<'_>> = Parser::new(readme).collect();
    let Some(section) = section(&events) else {
        return vec![format!(
            "README.md has no section ## {HEADING}: put it back, or remove this test"
        )];
    };
    let items = not_built(section);
    let mut found = Vec::new();
    if items.is_empty() {
        found.push(format!(
            "README.md, ## {HEADING}: no list follows a paragraph that says only \"{NOT_BUILT}\": put each thing not built there as an item that links to its issue, or remove this check if nothing is left"
        ));
    }
    found.extend(items.iter().filter(|item| !item.links_to_an_issue).map(|item| {
        format!("README.md, ## {HEADING}: \"{}\" is not built and links to no issue: link it to {ISSUES}NUMBER", item.text)
    }));
    found.extend(code_outside_tree_links(section).iter().filter_map(|span| {
        let why = command_fault(factory, span)?;
        Some(format!(
            "README.md, ## {HEADING}: `{span}`: {why}: name a command the factory has, or take it out"
        ))
    }));
    found
}

fn factory_with(names: &[&'static str]) -> Command {
    let mut factory =
        Command::new(commands::FACTORY).subcommands(names.iter().map(|name| Command::new(*name)));
    factory.build();
    factory
}

fn page(prose: &str, items: &str) -> String {
    format!(
        "# a\n\n## {HEADING}\n\n{prose}\n\n{NOT_BUILT}\n\n{items}\n\nMore.\n\n- not in the list\n\n## b\n\n- `gone`\n"
    )
}

#[test]
fn the_status_section_links_what_is_not_built_to_issues_and_names_commands_that_exist() {
    let readme = std::fs::read_to_string(workspace().join("README.md")).unwrap();
    let found = faults(&readme, &commands::factory());
    assert!(found.is_empty(), "{}", found.join("\n"));

    let linked = format!("- [a]({ISSUES}1)");
    let synthetic = page("`up` works.", &linked);
    assert_eq!(
        faults(&synthetic, &factory_with(&["up"])),
        Vec::<String>::new()
    );
    let gone = faults(&synthetic, &factory_with(&["down"]));
    assert_eq!(gone.len(), 1, "{gone:?}");
    assert!(gone[0].contains("has no subcommand up"), "{gone:?}");
    let unlinked = faults(&page("`up` works.", "- a"), &factory_with(&["up"]));
    assert_eq!(unlinked.len(), 1, "{unlinked:?}");
    assert!(
        unlinked[0].contains("\"a\" is not built and links to no issue"),
        "{unlinked:?}"
    );
}

#[test]
fn a_command_is_checked_wherever_the_section_names_it_but_a_tag_is_not_a_command() {
    let linked = format!("- [a]({ISSUES}1)");
    for (prose, items) in [
        ("`up`", linked.clone()),
        ("`<factory> up`", linked.clone()),
        ("`<factory>\nup`", linked.clone()),
        ("[`up`](docs/harness.md)", linked.clone()),
        (
            "[the `up` command][up]\n\n[up]: docs/harness.md",
            linked.clone(),
        ),
        (
            "A stray [ and `up`, then [b](docs/harness.md).",
            linked.clone(),
        ),
        ("Works.", format!("- [more of `up`]({ISSUES}1)")),
    ] {
        let page = page(prose, &items);
        assert_eq!(
            faults(&page, &factory_with(&["up"])),
            Vec::<String>::new(),
            "{page}"
        );
        let found = faults(&page, &factory_with(&["down"]));
        assert_eq!(found.len(), 1, "{page}: {found:?}");
        assert!(
            found[0].contains("<factory> has no subcommand up"),
            "{found:?}"
        );
    }
    let tag = page(&format!("The tag [`old-1`]({TREES}old-1)."), &linked);
    assert_eq!(faults(&tag, &factory_with(&["up"])), Vec::<String>::new());
}

#[test]
fn an_item_needs_a_numbered_issue_of_this_repository() {
    let of = |items: &str| faults(&page("Works.", items), &factory_with(&["up"]));
    for linked in [
        format!("- [a]({ISSUES}1)"),
        format!("- a thing\n  [wrapped]({ISSUES}12), later\n- [`up`]({ISSUES}3)"),
        format!("- [a\n  thing]({ISSUES}1)\n\n* [b]({ISSUES}2)\n  1. [c]({ISSUES}3)"),
        format!("- [a][1]\n\n[1]: {ISSUES}1"),
    ] {
        assert_eq!(of(&linked), Vec::<String>::new(), "{linked}");
    }
    for unlinked in [
        "- a second thing".to_owned(),
        format!("- a second thing [a]({ISSUES})"),
        format!("- a second thing [a]({ISSUES}new)"),
        "- a second thing [a](https://github.com/other/repo/issues/1)".to_owned(),
        format!("- [a]({ISSUES}1)\n- a second thing"),
        format!("- [a]({ISSUES}1)\n\n- a second thing"),
        format!("- [a]({ISSUES}1)\n\n\n- a second thing"),
        format!("- [a]({ISSUES}1)\n* a second thing"),
        format!("- [a]({ISSUES}1)\n+ a second thing"),
        format!("- [a]({ISSUES}1)\n1. a second thing"),
        format!("- [a]({ISSUES}1)\n  - a second thing"),
        format!("- a second thing\n  - [a]({ISSUES}1)"),
        format!("- [a]({ISSUES}1)\n\n<!-- later -->\n\n- a second thing"),
    ] {
        let found = of(&unlinked);
        assert_eq!(found.len(), 1, "{unlinked}: {found:?}");
        assert!(
            found[0].contains("\"a second thing") && found[0].contains("links to no issue"),
            "{found:?}"
        );
    }
    for listless in ["", "a thing"] {
        let found = of(listless);
        assert_eq!(found.len(), 1, "{listless}: {found:?}");
        assert!(found[0].contains("no list follows"), "{found:?}");
    }
}

#[test]
fn a_status_section_that_sends_the_reader_to_issue_titles_is_refused() {
    let found = faults(
        "# a\n\n## Status\n\n`up`/`down` with a stop time all work. Not built yet: lanes on a second\nmachine and a status per scope. The open issues whose titles start \"wf2:\"\nare the list.\n",
        &factory_with(&["up", "down"]),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("no list follows"), "{found:?}");
}
