use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::seen::{Seen, Week};
use super::{Counts, FEWEST_SESSIONS, Figures, Public, SharedFigure};
use crate::facts::Facts;

const WHAT_IT_IS: &str = "Figures about sessions of coding agents in one checkout. It holds counts, spreads and names from fixed lists, and nothing from a transcript.";
const NO_DEFAULT_BRANCH: &str = "the names of guides, of script tools and of the checks and jobs of a wf.toml, and the paths of files, as this checkout has no default branch to tell which files are shared";

#[derive(Debug, Clone, Copy, Serialize)]
struct Fields {
    figure: &'static str,
    week: &'static str,
    of: &'static str,
    sessions: &'static str,
    lower_quartile: &'static str,
    median: &'static str,
    upper_quartile: &'static str,
}

const FIELDS: Fields = Fields {
    figure: "The figure the row belongs to, described in head.figures.",
    week: "The ISO week the sessions began in, in UTC. No day or hour is given.",
    of: "What the row is about, such as one guard. Only names the repository or wf itself lists, or a friction's kind and hash. Absent when the figure is about sessions as a whole.",
    sessions: "How many sessions the row counts.",
    lower_quartile: "The value a quarter of these sessions do not exceed, by nearest rank. Absent when the figure only counts sessions.",
    median: "The value half of these sessions do not exceed, by nearest rank. Absent when the figure only counts sessions.",
    upper_quartile: "The value three quarters of these sessions do not exceed, by nearest rank. Absent when the figure only counts sessions. The least and the most are never given, as each is one session's.",
};

#[derive(Debug, Serialize)]
struct Described {
    figure: &'static str,
    says: &'static str,
}

#[derive(Debug, Serialize)]
struct Head {
    what: &'static str,
    fewest_sessions: usize,
    rows_left_out_for_fewer_sessions: usize,
    fields: Fields,
    figures: Vec<Described>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Row {
    figure: &'static str,
    week: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    of: Option<String>,
    sessions: usize,
    #[serde(flatten)]
    spread: Option<Spread>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct Spread {
    lower_quartile: u64,
    median: u64,
    upper_quartile: u64,
}

#[derive(Debug, Serialize)]
struct File {
    head: Head,
    rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Told {
    pub figure: &'static str,
    pub about_the_person: &'static str,
    pub rows: usize,
    pub of: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exported {
    #[serde(skip)]
    pub text: String,
    pub says: Vec<Told>,
    pub first_week: Option<String>,
    pub last_week: Option<String>,
    pub rows_left_out_for_fewer_sessions: usize,
    pub names_left_out: BTreeMap<&'static str, usize>,
    pub sessions_without_a_time: usize,
    pub lacking: Vec<&'static str>,
}

fn spread(mut values: Vec<u64>) -> Option<Spread> {
    values.sort_unstable();
    let quartile = |nth: usize| {
        let rank = (values.len() * nth).div_ceil(4);
        values.get(rank.checked_sub(1)?).copied()
    };
    Some(Spread {
        lower_quartile: quartile(1)?,
        median: quartile(2)?,
        upper_quartile: quartile(3)?,
    })
}

pub(crate) fn exported(
    public: &Public,
    listed: &[Figures],
    facts: &[Facts],
    read: impl FnOnce(&mut Seen<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<Exported> {
    let mut seen = Seen::new(public, listed, facts);
    let mut names = BTreeSet::new();
    for figure in &seen.figures {
        anyhow::ensure!(
            names.insert(figure.name),
            "two figures are named {}: rename one, so that a reader can tell their rows apart",
            figure.name
        );
    }
    if !public.has_a_default_branch {
        seen.lacks(NO_DEFAULT_BRANCH);
    }
    read(&mut seen)?;
    Exported::of(seen)
}

impl Exported {
    fn of(mut seen: Seen<'_>) -> anyhow::Result<Exported> {
        let figures = std::mem::take(&mut seen.figures);
        let mut rows = Vec::new();
        let mut says = Vec::new();
        let mut weeks: BTreeSet<Week> = BTreeSet::new();
        let mut too_few = 0;
        for figure in &figures {
            let mut told = Told::of(figure);
            for ((week, of), values) in seen.groups.remove(figure.name).unwrap_or_default() {
                if values.len() < FEWEST_SESSIONS {
                    too_few += 1;
                    continue;
                }
                weeks.insert(week);
                told.rows += 1;
                told.of.extend(of.clone());
                rows.push(Row {
                    figure: figure.name,
                    week: week.to_string(),
                    of,
                    sessions: values.len(),
                    spread: match figure.counts {
                        Counts::Sessions => None,
                        Counts::SpreadOverSessions => spread(values.into_values().collect()),
                    },
                });
            }
            if told.rows > 0 {
                says.push(told);
            }
        }
        let file = File {
            head: Head {
                what: WHAT_IT_IS,
                fewest_sessions: FEWEST_SESSIONS,
                rows_left_out_for_fewer_sessions: too_few,
                fields: FIELDS,
                figures: figures
                    .iter()
                    .map(|figure| Described {
                        figure: figure.name,
                        says: figure.says,
                    })
                    .collect(),
            },
            rows,
        };
        let mut text = serde_json::to_string_pretty(&file)?;
        text.push('\n');
        Ok(Exported {
            text,
            says,
            first_week: weeks.first().map(Week::to_string),
            last_week: weeks.last().map(Week::to_string),
            rows_left_out_for_fewer_sessions: too_few,
            names_left_out: seen
                .not_public
                .iter()
                .map(|(figure, names)| (*figure, names.len()))
                .collect(),
            sessions_without_a_time: seen.sessions_without_a_time,
            lacking: seen.lacking,
        })
    }
}

impl Told {
    fn of(figure: &SharedFigure) -> Told {
        Told {
            figure: figure.name,
            about_the_person: figure.about_the_person,
            rows: 0,
            of: BTreeSet::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use jiff::Timestamp;
    use serde_json::{Value, json};

    use super::{Exported, exported};
    use crate::check::{Checks, NamedChecks};
    use crate::export::own::read;
    use crate::export::{About, Counts, Figures, OWN, Public, SharedFigure};
    use crate::facts::{DerivedAs, Ended, Facts, Source, StartedBy};
    use crate::formats::Format;
    use crate::harness::Harness;

    const SECRET: &str = "zq81-token-of-nobody";
    const HOME: &str = "/home/quillon/ledger";
    const BRANCH: &str = "quillon/leave-vexley";
    const UNTRACKED: &str = "notes/quillon-pay.md";
    const PERSON: &str = "Quillon";
    const PRIVATE: [&str; 5] = [SECRET, HOME, BRANCH, UNTRACKED, PERSON];
    const PUBLIC_GUARD: &str = "no-verify";
    const PUBLIC_GUIDE: &str = "greet";

    fn counted(public: &str) -> BTreeMap<String, u64> {
        PRIVATE
            .iter()
            .map(|private| ((*private).to_owned(), 91))
            .chain([(public.to_owned(), 7)])
            .collect()
    }

    fn all_private() -> Vec<String> {
        PRIVATE.map(String::from).to_vec()
    }

    fn full_of_private_words(n: u64, app: &str) -> Facts {
        let day: i64 = i64::try_from(n % 5).unwrap();
        let began: Timestamp = "2026-01-05T03:17:41Z".parse().unwrap();
        let began = began + jiff::SignedDuration::from_hours(24 * day);
        let mut models = all_private();
        models.push(String::from("claude-opus-5-6"));
        Facts {
            session: format!("{PERSON}-{n}"),
            started_by: Some(StartedBy::Lane {
                unit: 990_001,
                attempt: 990_002,
            }),
            app: app.to_owned(),
            models: Some(models),
            first_event: Some(began),
            last_event: Some(began + jiff::SignedDuration::from_hours(1)),
            calls: Some(10 + n),
            failed_calls: Some(n),
            edits: Some(20 + n),
            checks: Some(Checks {
                run: 3,
                passed: 990_003,
                failed: 1,
                unknown: 990_004,
            }),
            guards: Some(counted(PUBLIC_GUARD)),
            guides: Some(counted(PUBLIC_GUIDE)),
            harness: Some(Harness {
                commit: Some(BRANCH.to_owned()),
                server_build: Some(SECRET.to_owned()),
                fingerprint: None,
                pieces: Some(
                    PRIVATE
                        .iter()
                        .map(|name| ((*name).to_owned(), None))
                        .collect(),
                ),
                untracked_folders: all_private(),
                unknown: None,
            }),
            ended: Some(Ended::AfterAnAnswer),
            read_from: Source::Transcript,
            broken_lines: Some(990_005),
            formats: Some(vec![Format {
                version: Some(PERSON.to_owned()),
                new_kinds_of_line: counted(HOME),
                new_kinds_of_block: counted(HOME),
                lines_without_a_field: counted(HOME),
                unreadable_lines: 990_006,
                ..Format::default()
            }]),
            unknown_items: Some(990_007),
            derived_as: DerivedAs::now(&NamedChecks::new([vec![HOME.to_owned()]])),
        }
    }

    fn sessions(count: u64) -> Vec<Facts> {
        (0..count)
            .map(|n| full_of_private_words(n, "codex"))
            .collect()
    }

    fn public() -> Public {
        Public {
            guards: [PUBLIC_GUARD.to_owned()].into(),
            guides: [PUBLIC_GUIDE.to_owned()].into(),
            has_a_default_branch: true,
            ..Public::default()
        }
    }

    fn of(facts: &[Facts]) -> Exported {
        exported(&public(), &[OWN], facts, |seen| read(facts, seen)).unwrap()
    }

    fn rows(exported: &Exported) -> Vec<Value> {
        let file: Value = serde_json::from_str(&exported.text).unwrap();
        file["rows"].as_array().unwrap().clone()
    }

    #[test]
    fn only_what_the_list_names_leaves_facts_whose_every_field_is_private() {
        let exported = of(&sessions(5));
        for private in PRIVATE {
            for words in [&exported.text, &format!("{:?}", exported.says)] {
                assert!(!words.contains(private), "{private} is in {words}");
            }
        }
        let week = "2026-W02";
        let counts = |figure: &str| json!({"figure": figure, "week": week, "sessions": 5});
        let split = |figure: &str, of: &str| json!({"figure": figure, "week": week, "of": of, "sessions": 5});
        let spread = |row: Value, [lower, median, upper]: [u64; 3]| {
            let mut row = row;
            row["lower_quartile"] = json!(lower);
            row["median"] = json!(median);
            row["upper_quartile"] = json!(upper);
            row
        };
        assert_eq!(
            rows(&exported),
            [
                counts("sessions"),
                split("sessions_by_starter", "lane"),
                split("sessions_by_app", "codex"),
                split("sessions_by_model", "claude-opus-5-6"),
                split("sessions_by_end", "after_an_answer"),
                spread(counts("calls"), [11, 12, 13]),
                spread(counts("failed_calls"), [1, 2, 3]),
                spread(counts("edits"), [21, 22, 23]),
                spread(counts("checks_run"), [3, 3, 3]),
                spread(counts("checks_failed"), [1, 1, 1]),
                spread(split("guards_fired", PUBLIC_GUARD), [7, 7, 7]),
                spread(split("guides_given", PUBLIC_GUIDE), [7, 7, 7]),
            ],
            "a field of the facts leaves only through a figure in OWN in crates/facts/src/export/own.rs: when you add one there, say what it tells about the person, and add its row here"
        );
        assert_eq!(
            exported.names_left_out,
            BTreeMap::from([
                ("sessions_by_model", 5),
                ("guards_fired", 5),
                ("guides_given", 5)
            ])
        );
    }

    #[test]
    fn an_app_that_is_not_known_is_counted_and_not_named() {
        let facts: Vec<Facts> = (0..5).map(|n| full_of_private_words(n, PERSON)).collect();
        let exported = of(&facts);
        assert!(!exported.text.contains(PERSON));
        assert_eq!(exported.names_left_out["sessions_by_app"], 1);
    }

    #[test]
    fn a_figure_over_four_sessions_is_left_out_and_counted_and_one_over_five_is_not() {
        let four = of(&sessions(4));
        assert_eq!(rows(&four), [json!(null); 0]);
        assert_eq!(four.rows_left_out_for_fewer_sessions, 12);
        let file: Value = serde_json::from_str(&four.text).unwrap();
        assert_eq!(file["head"]["rows_left_out_for_fewer_sessions"], 12);
        let five = of(&sessions(5));
        assert_eq!(rows(&five).len(), 12);
        assert_eq!(five.rows_left_out_for_fewer_sessions, 0);
    }

    #[test]
    fn the_same_facts_in_any_order_give_the_same_bytes_and_no_time_but_the_week() {
        let mut facts = sessions(9);
        let first = of(&facts);
        facts.reverse();
        assert_eq!(first, of(&facts));
        for time in ["2026-01", "03:17", "T03", "17:41"] {
            assert!(!first.text.contains(time), "{time} is in {}", first.text);
        }
    }

    #[test]
    fn a_session_without_a_time_is_in_no_row_and_is_counted() {
        let mut facts = sessions(6);
        (facts[0].first_event, facts[0].last_event) = (None, None);
        let exported = of(&facts);
        assert_eq!(exported.sessions_without_a_time, 1);
        assert!(rows(&exported).iter().all(|row| row["sessions"] == 5));
    }

    #[test]
    fn a_figure_in_no_list_is_refused() {
        const NEW: SharedFigure = SharedFigure {
            name: "broken_lines",
            says: "Lines that could not be read.",
            about_the_person: "nothing",
            counts: Counts::Sessions,
        };
        let facts = sessions(5);
        let without = exported(&public(), &[OWN], &facts, |seen| {
            seen.count(&NEW, &facts[0].session, 1)
        });
        assert!(without.unwrap_err().to_string().contains("is in no list"));
        let added = Figures {
            figures: &[NEW],
            read: |_, _| Ok(()),
        };
        let with = exported(&public(), &[OWN, added], &facts, |seen| {
            facts
                .iter()
                .try_for_each(|facts| seen.count(&NEW, &facts.session, 1))
        })
        .unwrap();
        assert_eq!(rows(&with).len(), 1);
    }

    #[test]
    fn every_kind_of_name_leaves_only_from_its_own_list() {
        let named = |name: &str| {
            let name = name.to_owned();
            [
                About::App(name.clone()),
                About::Model(name.clone()),
                About::Check(name.clone()),
                About::Job(name.clone()),
                About::Guard(name.clone()),
                About::Guide(name.clone()),
                About::Tool(name.clone()),
                About::File(name),
            ]
        };
        let known = Public {
            checks: ["a-check".to_owned()].into(),
            jobs: ["a-job".to_owned()].into(),
            guards: ["a-guard".to_owned()].into(),
            guides: ["a-guide".to_owned()].into(),
            tools: ["a_tool".to_owned()].into(),
            files: ["src/a.rs".to_owned()].into(),
            has_a_default_branch: true,
        };
        let lists_with = |name: &str| {
            named(name)
                .iter()
                .filter(|about| known.shown(about).is_some())
                .count()
        };
        for name in [
            "codex", "gpt-5", "a-check", "a-job", "a-guard", "a-guide", "a_tool", "src/a.rs",
        ] {
            assert_eq!(lists_with(name), 1, "{name}");
        }
        for private in PRIVATE {
            assert_eq!(lists_with(private), 0, "{private}");
        }
    }
}
