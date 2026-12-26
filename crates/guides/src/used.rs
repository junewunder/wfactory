mod came;
mod followed;
pub mod since;

use std::collections::BTreeMap;
use std::path::Path;

use jiff::SignedDuration;
use serde::Serialize;
use serde_json::json;
use wf::Hand;
use wf::report::{self, LoggedCall, SessionKey, Sources, Step, shell};

use self::came::Came;
use self::followed::Effect;
use crate::checkout::{files_in, has_a_file_of, in_checkout, tree_around};
use crate::given::{DELIVERED, HELD_BACK};
use crate::guide::{Guide, INSTRUCTIONS};

pub fn show(
    since: Option<SignedDuration>,
    gives_instructions: bool,
    hand: &mut Hand<'_>,
) -> anyhow::Result<()> {
    let since_micros = wf::since_micros(hand.now(), since)?;
    let reader = logdb::Reader::open(&wf::log_path(hand.state_dir()), None)?;
    let events = |name: &str| {
        reader.events(&logdb::Filter {
            name: Some(name.to_owned()),
            since_micros,
            limit: u32::MAX,
            ..Default::default()
        })
    };
    let given = events(OFFERED)?;
    let mut offers = offered_by_guide(&given);
    let of_the_repos_guides = |name: &str| -> anyhow::Result<Vec<logdb::EventRow>> {
        let mut rows = events(name)?;
        rows.retain(is_of_the_repos_guide);
        Ok(rows)
    };
    let deliveries = of_the_repos_guides(DELIVERED)?;
    let held_back = of_the_repos_guides(HELD_BACK)?;
    let mut came = came::by_guide(&deliveries, &held_back, &reader, hand)?;
    let sources = if offers.is_empty() {
        Sources::default()
    } else {
        report::load(&reader, false, hand.state_dir(), since_micros)?
    };
    let mut cues: BTreeMap<String, Option<String>> = offers
        .keys()
        .copied()
        .chain(deliveries.iter().chain(&held_back).filter_map(guide_of))
        .map(|name| (name.to_owned(), None))
        .collect();
    let mut files_here = None;
    let mut guides_here: Vec<Guide> = Vec::new();
    if let Ok(root) = hand.root() {
        files_here = Some(files_in(&tree_around(root)?)?);
        guides_here = in_checkout(root)?.guides;
        let named = guides_here.iter();
        cues.extend(named.map(|it| (it.name.clone(), Some(it.cue.clone()))));
        if gives_instructions {
            let beside = instructions::beside_code(root)?.into_iter();
            cues.extend(beside.map(|it| (it.path, Some(INSTRUCTIONS.to_owned()))));
        }
    }
    let mut effects = followed::by_guide(&guides_here, &deliveries, &reader, hand)?;
    let guides: Vec<_> = cues
        .into_iter()
        .map(|(name, cue)| {
            let attempts = offers.remove(name.as_str()).unwrap_or_default();
            let is_gone = files_here
                .as_ref()
                .map(|files| cue.is_none() && !has_a_file_of(files, &name));
            Usage {
                gone: is_gone,
                came: came.remove(&name).unwrap_or_default(),
                effect: effects.remove(&name),
                ..usage(name, cue, attempts, &deliveries, &sources)
            }
        })
        .collect();
    let measured = guides
        .iter()
        .filter_map(|guide| Some((guide.name.as_str(), guide.effect.as_ref()?)));
    let left_undone = followed::left_undone_by_many(measured);
    let mut human: Vec<String> = guides.iter().map(Usage::human).collect();
    human.extend(followed::left_undone_in_words(&left_undone));
    hand.show(
        &human.join("\n"),
        &json!({ "guides": guides, "a_check_or_a_guard_should_hold": left_undone }),
    )
}

const NOT_MEASURED: &str = "not measured";

const OFFERED: &str = "arm.given";
const NOT_HERE: &str = "No guide of this checkout.";
const GONE: &str = "Gone: its file is no longer in this checkout.";

#[derive(Serialize)]
struct Usage {
    name: String,
    cue: Option<String>,
    offered: usize,
    opened: usize,
    delivered: usize,
    attempts: Vec<Attempt>,
    gone: Option<bool>,
    #[serde(flatten)]
    came: Came,
    effect: Option<Effect>,
}

#[derive(Serialize)]
struct Attempt {
    unit: i64,
    attempt: i64,
    opened: bool,
}

fn offered_by_guide(given: &[logdb::EventRow]) -> BTreeMap<&str, BTreeMap<SessionKey, Attempt>> {
    let mut offers = BTreeMap::new();
    for row in given {
        if let Some(session @ SessionKey::OfUnit { unit, attempt, .. }) =
            report::session_of(&row.fields)
        {
            for name in guides_offered(row) {
                offers.entry(name).or_insert_with(BTreeMap::new).insert(
                    session.without_job(),
                    Attempt {
                        unit,
                        attempt,
                        opened: false,
                    },
                );
            }
        }
    }
    offers
}

fn is_of_the_repos_guide(row: &logdb::EventRow) -> bool {
    row.fields["personal"].is_null()
}

fn guides_offered(row: &logdb::EventRow) -> impl Iterator<Item = &str> {
    let names = row.fields["guides"].as_str().unwrap_or_default();
    names.split(',').filter(|name| !name.is_empty())
}

fn guide_of(row: &logdb::EventRow) -> Option<&str> {
    row.fields["guide"].as_str()
}

fn usage(
    name: String,
    cue: Option<String>,
    mut attempts: BTreeMap<SessionKey, Attempt>,
    deliveries: &[logdb::EventRow],
    sources: &Sources,
) -> Usage {
    let path = Path::new(lane::GATHERED_DIR).join(format!("{name}.md"));
    for call in &sources.calls {
        if call.step == Step::Session
            && let Some(attempt) = attempts.get_mut(&call.session.without_job())
            && !attempt.opened
        {
            attempt.opened = reads(call, call.directory(&sources.workspaces), &path);
        }
    }
    Usage {
        offered: attempts.len(),
        opened: attempts.values().filter(|attempt| attempt.opened).count(),
        delivered: deliveries
            .iter()
            .filter(|row| guide_of(row) == Some(name.as_str()))
            .count(),
        attempts: attempts.into_values().collect(),
        name,
        cue,
        gone: None,
        came: Came::default(),
        effect: None,
    }
}

fn reads(call: &LoggedCall, workspace: Option<&Path>, guide: &Path) -> bool {
    let matches = |path: String| Path::new(&report::relative(&path, workspace)) == guide;
    match call.tool.as_str() {
        report::READ_TOOL => report::read_path(&call.input).is_some_and(matches),
        report::BASH_TOOL => shell_reads(&call.input, &matches),
        _ => false,
    }
}

fn shell_reads(command: &str, matches: &impl Fn(String) -> bool) -> bool {
    shell::everything_ran(&shell::pipelines(command), shell::Variables::new())
        .iter()
        .flat_map(|ran| ran.reads().into_iter().chain(ran.searches_in()))
        .any(matches)
}

impl Usage {
    fn human(&self) -> String {
        let not_here = if self.gone == Some(true) {
            GONE
        } else {
            NOT_HERE
        };
        let mut lines = vec![format!(
            "{} ({})\n  {} offered, {} opened, {} delivered",
            self.cue.as_deref().unwrap_or(not_here),
            self.name,
            self.offered,
            self.opened,
            self.delivered
        )];
        for Attempt {
            unit,
            attempt,
            opened,
        } in &self.attempts
        {
            let read = if *opened { "opened" } else { "no read logged" };
            lines.push(format!("  unit {unit}, attempt {attempt}  {read}"));
        }
        lines.extend(self.came.human());
        match &self.effect {
            Some(effect) => lines.extend(effect.human()),
            None => lines.push(format!("  {NOT_MEASURED}")),
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use shell_cases::SHELL_CASES;

    use super::shell_reads;

    const GUIDE: &str = ".wf-gathered/machine-first.md";

    #[test]
    fn each_shell_case_opens_a_guide_when_it_reads_or_searches_it() {
        for case in SHELL_CASES {
            let asked = case.asked_of(&format!("tail {GUIDE}"), GUIDE);
            assert_eq!(
                shell_reads(&asked.command, &|path| path == GUIDE),
                asked.opens_it(),
                "{}",
                asked.command
            );
        }
    }
}
