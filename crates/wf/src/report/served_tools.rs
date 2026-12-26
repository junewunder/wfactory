use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::shell::is_number;
use super::{LOGGED_BEFORE_THE_UNIT_RENAME, integer, named, text};
use crate::commands::table;
use crate::mcp::HARNESS_TOOLS;
use crate::output::Render;
use crate::tool_answer::WHY_REFUSED_CHARS;

const CALLED_EVENT: &str = "tool.called";
const UNKNOWN: &str = "unknown";
const CUT: char = '…';
const HEX_ID_CHARS: usize = 4;
const RUNS_OF_AN_ID: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refusals {
    pub why: Option<String>,
    pub calls: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServedTool {
    pub tool: String,
    pub waits_by_design: bool,
    pub calls: usize,
    pub sessions: usize,
    pub refused: usize,
    pub refusals: Vec<Refusals>,
    pub reasons_not_shown: usize,
    pub timed: usize,
    pub median_ms: Option<i64>,
    pub longest_ms: Option<i64>,
    pub answers_cut: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServedTools {
    pub tools: Vec<ServedTool>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CalledIn {
    LanesSession {
        unit: Option<i64>,
        attempt: Option<i64>,
        effect: Option<i64>,
    },
    OpenedSession(String),
}

#[derive(Default)]
struct Tally {
    calls: usize,
    sessions: BTreeSet<CalledIn>,
    refused: usize,
    reasons: Vec<String>,
    took_ms: Vec<i64>,
    answers_cut: usize,
}

pub fn served_tools(
    reader: &logdb::Reader,
    since_micros: Option<i64>,
    top: usize,
) -> Result<ServedTools, logdb::Error> {
    let mut tallies: BTreeMap<String, Tally> = BTreeMap::new();
    for row in reader.events(&named(CALLED_EVENT, since_micros))? {
        let fields = &row.fields;
        let tally = tallies.entry(text(fields, "tool")).or_default();
        tally.calls += 1;
        tally
            .sessions
            .insert(match fields["owner_session"].as_str() {
                Some(session) => CalledIn::OpenedSession(session.to_owned()),
                None => CalledIn::LanesSession {
                    unit: integer(fields, "unit")
                        .or_else(|| integer(fields, LOGGED_BEFORE_THE_UNIT_RENAME)),
                    attempt: integer(fields, "attempt"),
                    effect: integer(fields, "effect"),
                },
            });
        tally.refused += usize::from(fields["refused"] == true);
        tally
            .reasons
            .extend(fields["why"].as_str().map(str::to_owned));
        tally.took_ms.extend(integer(fields, "took_ms"));
        tally.answers_cut += usize::from(integer(fields, "left_out_bytes").is_some());
    }
    let mut tools: Vec<ServedTool> = tallies
        .into_iter()
        .map(|(tool, tally)| tally.of_tool(tool, top))
        .collect();
    tools.sort_by_key(|tool| (Reverse(tool.refused), Reverse(tool.calls)));
    Ok(ServedTools { tools })
}

impl Tally {
    fn of_tool(mut self, tool: String, top: usize) -> ServedTool {
        self.took_ms.sort_unstable();
        let mut refusals = grouped(&self.reasons);
        let unknown = self.refused.saturating_sub(self.reasons.len());
        if unknown > 0 {
            refusals.push(Refusals {
                why: None,
                calls: unknown,
            });
        }
        refusals.sort_by_key(|refusals| Reverse(refusals.calls));
        let reasons_not_shown = refusals.len().saturating_sub(top);
        refusals.truncate(top);
        ServedTool {
            waits_by_design: HARNESS_TOOLS
                .iter()
                .any(|known| known.name == tool && known.waits),
            tool,
            calls: self.calls,
            sessions: self.sessions.len(),
            refused: self.refused,
            refusals,
            reasons_not_shown,
            timed: self.took_ms.len(),
            median_ms: self
                .took_ms
                .get(self.took_ms.len().saturating_sub(1) / 2)
                .copied(),
            longest_ms: self.took_ms.last().copied(),
            answers_cut: self.answers_cut,
        }
    }
}

fn grouped(reasons: &[String]) -> Vec<Refusals> {
    let mut whole: BTreeMap<String, usize> = BTreeMap::new();
    let mut cut: BTreeMap<String, usize> = BTreeMap::new();
    for reason in reasons {
        match without_its_cut_end(reason) {
            Some(kept) => *cut.entry(shape(kept)).or_default() += 1,
            None => *whole.entry(shape(reason)).or_default() += 1,
        }
    }
    let mut shortest_to_longest: Vec<(String, usize)> = cut.into_iter().collect();
    shortest_to_longest.sort_by_key(|(shape, _)| shape.len());
    let mut still_cut: Vec<(String, usize)> = Vec::new();
    while let Some((shape, calls)) = shortest_to_longest.pop() {
        let goes_on = |longer: &str| longer.starts_with(&shape);
        if let Some((_, counted)) = whole.iter_mut().find(|(longer, _)| goes_on(longer)) {
            *counted += calls;
        } else if let Some((_, counted)) = still_cut.iter_mut().find(|(longer, _)| goes_on(longer))
        {
            *counted += calls;
        } else {
            still_cut.push((shape, calls));
        }
    }
    let still_cut = still_cut
        .into_iter()
        .map(|(shape, calls)| (format!("{shape} {CUT}"), calls));
    whole
        .into_iter()
        .chain(still_cut)
        .map(|(why, calls)| Refusals {
            why: Some(why),
            calls,
        })
        .collect()
}

fn without_its_cut_end(reason: &str) -> Option<&str> {
    let kept = reason
        .strip_suffix(CUT)
        .filter(|_| reason.chars().count() == WHY_REFUSED_CHARS)?;
    let last_whole_word = kept.rfind(char::is_whitespace).unwrap_or(kept.len());
    Some(kept[..last_whole_word].trim_end())
}

fn shape(reason: &str) -> String {
    let is_between_words = |c: char| c.is_whitespace() || "\"'`“”‘’,;()[]{}<>=|".contains(c);
    reason
        .split_inclusive(is_between_words)
        .map(|word_and_end| {
            let word = word_and_end.trim_end_matches(is_between_words);
            let end = &word_and_end[word.len()..];
            let bare = word.trim_end_matches(['.', ':', '!', '?']);
            format!("{}{}{end}", word_shape(bare), &word[bare.len()..])
        })
        .collect()
}

fn word_shape(word: &str) -> String {
    if is_number(word) || uuid::Uuid::parse_str(word).is_ok() {
        String::from("<n>")
    } else if is_path(word) {
        String::from("<path>")
    } else {
        word.split_inclusive(|c: char| !c.is_alphanumeric())
            .map(|part_and_end| {
                let part = part_and_end.trim_end_matches(|c: char| !c.is_alphanumeric());
                format!("{}{}", part_shape(part), &part_and_end[part.len()..])
            })
            .collect()
    }
}

fn is_path(word: &str) -> bool {
    let names_a_file = || {
        word.starts_with(|c: char| !c.is_ascii_digit())
            && word
                .rsplit_once('.')
                .is_some_and(|(_, extension)| extension.starts_with(char::is_alphanumeric))
    };
    word.chars().any(char::is_alphanumeric) && (word.contains('/') || names_a_file())
}

fn part_shape(part: &str) -> String {
    let mut runs: Vec<(bool, String)> = Vec::new();
    for c in part.chars() {
        let digit = c.is_ascii_digit();
        match runs.last_mut() {
            Some((of_digits, run)) if *of_digits == digit => run.push(c),
            _ => runs.push((digit, String::from(c))),
        }
    }
    let is_hex =
        part.len() >= HEX_ID_CHARS && part.chars().all(|c| c.is_ascii_hexdigit()) && runs.len() > 1;
    if is_hex || runs.len() >= RUNS_OF_AN_ID {
        return String::from("<n>");
    }
    runs.into_iter()
        .map(|(digits, run)| if digits { String::from("<n>") } else { run })
        .collect()
}

fn duration(ms: Option<i64>) -> String {
    match ms {
        None => String::from(UNKNOWN),
        Some(ms) if ms < 1_000 => format!("{ms} ms"),
        Some(ms) if ms < 60_000 => format!("{:.1} s", ms as f64 / 1e3),
        Some(ms) => format!("{:.1} min", ms as f64 / 6e4),
    }
}

impl Render for ServedTools {
    fn human(&self) -> String {
        if self.tools.is_empty() {
            return String::from("no session called a tool the factory serves");
        }
        let mut counts =
            vec![["TOOL", "CALLS", "SESSIONS", "REFUSED", "ANSWERS CUT"].map(String::from)];
        counts.extend(self.tools.iter().map(|tool| {
            [
                tool.tool.clone(),
                tool.calls.to_string(),
                tool.sessions.to_string(),
                tool.refused.to_string(),
                tool.answers_cut.to_string(),
            ]
        }));
        let mut reasons = vec![["TOOL", "CALLS", "WHY"].map(String::from)];
        for tool in &self.tools {
            reasons.extend(tool.refusals.iter().map(|refusals| {
                [
                    tool.tool.clone(),
                    refusals.calls.to_string(),
                    refusals.why.clone().unwrap_or_else(|| UNKNOWN.to_owned()),
                ]
            }));
            if tool.reasons_not_shown > 0 {
                reasons.push([
                    tool.tool.clone(),
                    String::new(),
                    format!("and {} more reasons: see --top", tool.reasons_not_shown),
                ]);
            }
        }
        let mut slowest: Vec<&ServedTool> = self.tools.iter().collect();
        slowest.sort_by_key(|tool| {
            (
                tool.waits_by_design,
                Reverse(tool.median_ms),
                Reverse(tool.longest_ms),
            )
        });
        let mut times = vec![["TOOL", "MEDIAN", "LONGEST", "TIMED", "WAITS"].map(String::from)];
        times.extend(slowest.into_iter().map(|tool| {
            [
                tool.tool.clone(),
                duration(tool.median_ms),
                duration(tool.longest_ms),
                format!("{} of {}", tool.timed, tool.calls),
                String::from(if tool.waits_by_design {
                    "by design"
                } else {
                    "no"
                }),
            ]
        }));
        let refusals = if reasons.len() == 1 {
            String::from("why calls were refused: none was")
        } else {
            format!("why calls were refused\n{}", table(&reasons))
        };
        [
            table(&counts),
            refusals,
            format!("slowest first\n{}", table(&times)),
        ]
        .join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::{WHY_REFUSED_CHARS, grouped, shape};
    use crate::report::cut;

    #[test]
    fn numbers_ids_and_paths_are_replaced_and_the_words_around_them_stay() {
        for (reason, expected) in [
            ("no job 12: call job", "no job <n>: call job"),
            (
                "unit #7 is held, see q:31.",
                "unit #<n> is held, see q:<n>.",
            ),
            (
                "cannot read /w/a b.txt: gone",
                "cannot read <path> <path>: gone",
            ),
            ("cannot read \"src/a.rs:4\"", "cannot read \"<path>\""),
            ("branch topic/unit-8a3907-825 moved", "branch <path> moved"),
            ("no commit 553d3d13d here", "no commit <n> here"),
            ("no unit-8a3907-825", "no unit-<n>-<n>"),
            (
                "session 0b7e8a52-1f4d-4c6b-abcd-3d2f1a0b9c8d ended",
                "session <n> ended",
            ),
            (
                "start_job takes name, one of: test: unknown field `nme`",
                "start_job takes name, one of: test: unknown field `nme`",
            ),
        ] {
            assert_eq!(shape(reason), expected, "{reason}");
        }
    }

    #[test]
    fn long_refusals_cut_at_different_words_are_one_reason() {
        let refused = |path: &str| {
            let words = "say it again ".repeat(WHY_REFUSED_CHARS / 10);
            cut(&format!("cannot read {path}: {words}"), WHY_REFUSED_CHARS)
        };
        let counted = grouped(&[
            refused("/a"),
            refused("/a/much/longer/path/to/a/file"),
            refused("/a/path"),
            String::from("cannot write /a"),
        ]);
        let calls: Vec<usize> = counted.iter().map(|refusals| refusals.calls).collect();
        assert_eq!(calls, [1, 3], "{counted:#?}");
        let why = counted[1].why.as_deref().unwrap();
        assert!(why.starts_with("cannot read <path>: say it again"), "{why}");
        assert!(why.ends_with(" …"), "{why}");
    }
}
