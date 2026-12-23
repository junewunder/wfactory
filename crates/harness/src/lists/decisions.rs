use std::collections::BTreeSet;

use pulldown_cmark::{Event, HeadingLevel, Parser, Tag};

use super::entries::{self, Entry, Section};

pub const FILE: &str = "docs/decisions.md";

pub fn merged(sides: [&str; 3]) -> Option<String> {
    let sides = sides.map(topics);
    let merged = entries::merged(sides.each_ref().map(Vec::as_slice))?;
    let [base, _, pr] = &sides;
    if entries::repeats_a_name([&merged, base, pr].map(|side| headings(side)))
        || may_be_retitled(&merged, &sides)
    {
        return None;
    }
    let blocks: Vec<&str> = merged
        .iter()
        .flat_map(|topic| {
            [&topic.intro]
                .into_iter()
                .chain(topic.entries.iter().map(|entry| &entry.text))
        })
        .map(String::as_str)
        .filter(|block| !block.is_empty())
        .collect();
    Some(format!("{}\n", blocks.join("\n\n")))
}

fn topics(text: &str) -> Vec<Section> {
    let mut starts: Vec<(usize, HeadingLevel)> = Parser::new(text)
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            Event::Start(Tag::Heading { level, .. })
                if ["## ", "### "]
                    .iter()
                    .any(|opens| text[range.start..].starts_with(opens))
                    && (range.start == 0 || text[..range.start].ends_with('\n')) =>
            {
                Some((range.start, level))
            }
            _ => None,
        })
        .collect();
    starts.push((text.len(), HeadingLevel::H2));
    let mut topics = vec![topic("", &text[..starts[0].0])];
    for pair in starts.windows(2) {
        let [(start, level), (end, _)] = pair else {
            continue;
        };
        let block = &text[*start..*end];
        let heading = block.lines().next().unwrap_or_default().trim_end();
        match topics.last_mut() {
            Some(topic) if *level == HeadingLevel::H3 => topic.entries.push(Entry {
                name: heading.to_owned(),
                text: block.trim_end().to_owned(),
            }),
            _ => topics.push(topic(heading, block)),
        }
    }
    topics
}

fn topic(heading: &str, intro: &str) -> Section {
    Section {
        name: vec![heading.to_owned()],
        intro: intro.trim_end().to_owned(),
        entries: Vec::new(),
        exists_for_its_entries: false,
    }
}

fn headings(topics: &[Section]) -> Vec<&str> {
    placed_headings(topics)
        .into_iter()
        .map(|(_, heading)| heading)
        .collect()
}

fn placed_headings(topics: &[Section]) -> Vec<(&[String], &str)> {
    topics
        .iter()
        .flat_map(|topic| {
            let own = topic.name.iter().map(|heading| (&[][..], heading.as_str()));
            let entries = topic
                .entries
                .iter()
                .map(|entry| (topic.name.as_slice(), entry.name.as_str()));
            own.chain(entries)
        })
        .collect()
}

fn may_be_retitled(merged: &[Section], sides: &[Vec<Section>; 3]) -> bool {
    let [base, ancestor, pr] = sides
        .each_ref()
        .map(|side| BTreeSet::from_iter(placed_headings(side)));
    let both_removed = ancestor
        .iter()
        .any(|heading| !base.contains(heading) && !pr.contains(heading));
    let one_added = placed_headings(merged).iter().any(|heading| {
        !ancestor.contains(heading) && !(base.contains(heading) && pr.contains(heading))
    });
    both_removed && one_added
}
