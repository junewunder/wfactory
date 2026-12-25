use clap::Command;

use super::{code_spans, commands, workspace};

const HEADING: &str = "## Status";
const NOT_BUILT: &str = "Not built yet:";
const ISSUES: &str = "https://github.com/junewunder/wfactory/issues/";

fn section(readme: &str) -> Option<&str> {
    let (_, after) = readme.split_once(&format!("\n{HEADING}\n"))?;
    Some(after.split("\n## ").next().unwrap_or(after))
}

fn not_built(section: &str) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    for line in section
        .lines()
        .skip_while(|line| *line != NOT_BUILT)
        .skip(1)
        .skip_while(|line| line.is_empty())
        .take_while(|line| !line.is_empty())
    {
        match (line.strip_prefix("- "), items.last_mut()) {
            (None, Some(item)) => {
                item.push(' ');
                item.push_str(line.trim());
            }
            (None, None) => {}
            (Some(item), _) => items.push(item.to_owned()),
        }
    }
    items
}

fn links_to_an_issue(item: &str) -> bool {
    item.split(&format!("]({ISSUES}")).skip(1).any(|after| {
        after.split_once(')').is_some_and(|(number, _)| {
            !number.is_empty() && number.bytes().all(|digit| digit.is_ascii_digit())
        })
    })
}

fn without_links(text: &str) -> String {
    let mut kept = String::new();
    let mut rest = text;
    while let Some((before, opened)) = rest.split_once('[') {
        kept.push_str(before);
        rest = opened
            .split_once("](")
            .and_then(|(_, target)| target.split_once(')'))
            .map_or(opened, |(_, after)| after);
    }
    kept + rest
}

fn faults(readme: &str, factory: &Command) -> Vec<String> {
    let Some(section) = section(readme) else {
        return vec![format!(
            "README.md has no section {HEADING}: put it back, or remove this test"
        )];
    };
    let items = not_built(section);
    let mut found = Vec::new();
    if items.is_empty() {
        found.push(format!(
            "README.md, {HEADING}: no list follows a line that says only \"{NOT_BUILT}\": put each thing not built there as an item that links to its issue, or remove this check if nothing is left"
        ));
    }
    found.extend(items.iter().filter(|item| !links_to_an_issue(item)).map(|item| {
        format!("README.md, {HEADING}: \"{item}\" is not built and links to no issue: link it to {ISSUES}NUMBER")
    }));
    found.extend(code_spans(&without_links(section)).iter().filter_map(|span| {
        let why = commands::fault(factory, &format!("<factory> {span}"))?;
        Some(format!(
            "README.md, {HEADING}: `{span}`: {why}: name a command the factory has, or take it out"
        ))
    }));
    found
}

fn factory_without(gone: &str) -> Command {
    let factory = commands::factory();
    Command::new(factory.get_name().to_owned()).subcommands(
        factory
            .get_subcommands()
            .filter(|command| command.get_name() != gone)
            .cloned(),
    )
}

#[test]
fn the_status_section_links_what_is_not_built_to_issues_and_names_commands_that_exist() {
    let readme = std::fs::read_to_string(workspace().join("README.md")).unwrap();
    let factory = commands::factory();
    let found = faults(&readme, &factory);
    assert!(found.is_empty(), "{}", found.join("\n"));

    for item in not_built(section(&readme).unwrap()) {
        let unlinked = item.replace(ISSUES, "https://example.com/");
        let found = faults(&readme.replacen(&item, &unlinked, 1), &factory);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("links to no issue"), "{found:?}");
    }
    for gone in ["up", "down", "stack-lander"] {
        let found = faults(&readme, &factory_without(gone));
        assert_eq!(found.len(), 1, "{gone}: {found:?}");
        assert!(
            found[0].contains(&format!("has no subcommand {gone}")),
            "{found:?}"
        );
    }
}

#[test]
fn an_item_needs_a_numbered_issue_of_this_repository() {
    let of = |items: &str| {
        faults(
            &format!("# a\n\n{HEADING}\n\n{NOT_BUILT}\n\n{items}\n\nMore.\n\n## b\n\n- `gone`\n"),
            &commands::factory(),
        )
    };
    for linked in [
        format!("- [a]({ISSUES}1)"),
        format!("- a thing\n  [wrapped]({ISSUES}12), later\n- [`b`]({ISSUES}3)"),
    ] {
        assert_eq!(of(&linked), Vec::<String>::new(), "{linked}");
    }
    for unlinked in [
        "- a thing".to_owned(),
        format!("- [a]({ISSUES})"),
        format!("- [a]({ISSUES}new)"),
        "- [a](https://github.com/other/repo/issues/1)".to_owned(),
        format!("- [a]({ISSUES}1)\n- a second thing"),
    ] {
        let found = of(&unlinked);
        assert_eq!(found.len(), 1, "{unlinked}: {found:?}");
        assert!(found[0].contains("links to no issue"), "{found:?}");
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
        &commands::factory(),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("no list follows"), "{found:?}");
}
