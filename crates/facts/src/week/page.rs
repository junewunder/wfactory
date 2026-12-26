use jiff::Timestamp;
use wf::json;

use super::{Section, SectionTold, Standing, WEEK, Weeks, checks, edited, ended, sessions};

const MOST_LINES: usize = 30;
const LINES_KEPT_FOR_THE_END: usize = 2;

pub struct Page {
    now: Timestamp,
    standing: Standing,
    main: Vec<String>,
    told: Vec<(&'static str, SectionTold)>,
}

fn main_numbers(weeks: &Weeks<'_>) -> Vec<String> {
    let this = &weeks.opened.this;
    if this.is_empty() {
        return vec![String::from(
            "no session was started by a person or a program",
        )];
    }
    vec![
        format!("{}; {}", sessions::in_words(this), edited::in_words(this)),
        format!("{}; {}", checks::in_words(this), ended::in_words(this)),
    ]
}

impl Page {
    pub(super) fn of<'l>(
        weeks: &Weeks<'_>,
        sections: impl Iterator<Item = &'l Section>,
    ) -> anyhow::Result<Page> {
        Ok(Page {
            now: weeks.now,
            standing: weeks.opened.standing(),
            main: main_numbers(weeks),
            told: sections
                .map(|section| Ok((section.name, (section.tell)(weeks)?)))
                .collect::<anyhow::Result<_>>()?,
        })
    }

    fn headline(&self) -> String {
        let changed: Vec<&str> = self
            .told
            .iter()
            .filter(|(_, told)| told.is_a_change)
            .map(|(name, _)| *name)
            .collect();
        if !changed.is_empty() {
            return format!("unlike the weeks before: {}", changed.join(", "));
        }
        String::from(match self.standing {
            Standing::TooFewSessions => "too few sessions to compare with other weeks",
            Standing::TooFewEarlierWeeks => "too few earlier weeks to compare with",
            Standing::Compared => "nothing unusual",
        })
    }

    fn fitting(&self, room: usize) -> &[(&'static str, SectionTold)] {
        let mut used = 0;
        let fitting = self
            .told
            .iter()
            .take_while(|(_, told)| {
                used += told.lines().count();
                used <= room
            })
            .count();
        &self.told[..fitting]
    }

    pub fn in_words(&self) -> String {
        let mut lines = vec![
            format!(
                "Agents in this repository, 7 days to {}",
                self.now.strftime("%Y-%m-%d")
            ),
            self.headline(),
        ];
        lines.extend(self.main.iter().cloned());
        let shown = self.fitting(MOST_LINES - LINES_KEPT_FOR_THE_END - lines.len());
        lines.extend(
            shown
                .iter()
                .flat_map(|(_, told)| told.lines().map(str::to_owned)),
        );
        let dropped = self.told[shown.len()..]
            .iter()
            .filter(|(_, told)| told.lines().next().is_some())
            .count();
        if dropped > 0 {
            let sections = if dropped == 1 { "section" } else { "sections" };
            lines.push(format!("and {dropped} more {sections}: --json has them"));
        }
        if let Some(to_do) = to_do_of(shown) {
            lines.push(format!("to do: {to_do}"));
        }
        lines.join("\n")
    }

    pub fn whole(&self) -> serde_json::Value {
        let sections: Vec<_> = self
            .told
            .iter()
            .map(|(name, told)| {
                json!({
                    "name": name,
                    "lines": told.lines().collect::<Vec<_>>(),
                    "is_a_change": told.is_a_change,
                    "to_do": told.to_do,
                    "whole": told.whole,
                })
            })
            .collect();
        json!({
            "to": self.now,
            "days": WEEK.as_hours() / 24,
            "headline": self.headline(),
            "standing": self.standing,
            "main": self.main,
            "sections": sections,
        })
    }
}

fn to_do_of<'t>(shown: &'t [(&'static str, SectionTold)]) -> Option<&'t str> {
    shown.iter().find_map(|(_, told)| told.to_do.as_deref())
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::super::{SectionTold, Standing};
    use super::{MOST_LINES, Page};

    const NAMES: [&str; 12] = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
        "twelve",
    ];

    fn section(name: &str) -> [String; 3] {
        ["first", "second", "third"].map(|which| format!("{name} has a {which} thing to say"))
    }

    fn page(names: &[&'static str], line_ends: &str) -> Page {
        Page {
            now: Timestamp::UNIX_EPOCH,
            standing: Standing::Compared,
            main: vec![String::from("main one"), String::from("main two")],
            told: names
                .iter()
                .map(|name| {
                    let told = SectionTold {
                        lines: section(name).map(|line| Some(line + line_ends)),
                        is_a_change: true,
                        to_do: Some(format!("look at {name}")),
                        whole: serde_json::json!({"of": name}),
                    };
                    (*name, told)
                })
                .collect(),
        }
    }

    #[test]
    fn twelve_sections_stay_within_the_page_and_whole_ones_go_from_the_end_with_a_count() {
        let page = page(&NAMES, "");
        let words = page.in_words();
        let lines: Vec<&str> = words.lines().collect();
        assert!(lines.len() <= MOST_LINES, "{} lines", lines.len());
        let said = |name: &str| {
            let whole = section(name);
            let said = whole.iter().filter(|line| lines.contains(&line.as_str()));
            said.count()
        };
        assert_eq!(NAMES.map(said), [3, 3, 3, 3, 3, 3, 3, 3, 0, 0, 0, 0]);
        assert_eq!(
            lines[lines.len() - 2..],
            ["and 4 more sections: --json has them", "to do: look at one"]
        );
        let whole = page.whole();
        let sections = whole["sections"].as_array().unwrap();
        for (name, told) in NAMES.iter().zip(sections) {
            assert_eq!(told["lines"], serde_json::json!(section(name)));
            assert_eq!(told["whole"]["of"], *name);
        }
        assert_eq!(sections.len(), NAMES.len());
    }

    #[test]
    fn a_line_with_a_line_break_in_it_counts_as_the_lines_it_takes() {
        let words = page(&NAMES, "\nand more of it").in_words();
        assert!(words.lines().count() <= MOST_LINES, "{words}");
        assert!(words.contains("and 8 more sections"), "{words}");
    }

    #[test]
    fn sections_that_all_fit_are_shown_with_no_count() {
        let words = page(&NAMES[..8], "").in_words();
        assert_eq!(words.lines().count(), MOST_LINES - 1);
        assert!(!words.contains("more section"), "{words}");
    }
}
