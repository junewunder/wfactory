use wf::json;

use super::{Counted, Section, SectionTold, Weeks, checks};
use crate::facts::Facts;

pub const SECTION: Section = Section {
    name: "coverage",
    tell,
};
const SEE_WHAT: &str = "see what wf did not understand, and of which version of the app, with facts formats --since 7d";

fn is_read_in_part(facts: &Facts) -> bool {
    facts.started_by.is_none()
        || facts.edits.is_none()
        || facts.checks.is_none()
        || facts.ended.is_none()
}

fn read_in_part(sessions: &[Facts]) -> Counted {
    let count = sessions.iter().filter(|facts| is_read_in_part(facts));
    Counted::part(count.count(), sessions.len())
}

fn left_out(weeks: &Weeks<'_>, without_an_id: usize) -> Option<String> {
    let left_out: Vec<String> = [
        (weeks.without_a_time, "without a time"),
        (without_an_id, "of lanes without an id"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, which)| format!("{count} {which}"))
    .collect();
    (!left_out.is_empty())
        .then(|| format!("sessions left out, of any time: {}", left_out.join(" and ")))
}

fn not_known(checks: usize, unknown_items: u64, broken_lines: u64) -> Option<String> {
    let not_known: Vec<String> = [
        (checks > 0).then(|| format!("results of checks ({checks})")),
        (unknown_items > 0)
            .then(|| format!("items of a new kind in transcripts ({unknown_items})")),
        (broken_lines > 0).then(|| format!("broken lines of transcripts ({broken_lines})")),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!not_known.is_empty()).then(|| format!("not known: {}", not_known.join(", ")))
}

fn tell(weeks: &Weeks<'_>) -> anyhow::Result<SectionTold> {
    let in_part = weeks
        .sessions_this_week()
        .filter(|facts| is_read_in_part(facts))
        .count();
    let broken_lines: u64 = weeks
        .sessions_this_week()
        .filter_map(|facts| facts.broken_lines)
        .sum();
    let unknown_items: u64 = weeks
        .sessions_this_week()
        .filter_map(|facts| facts.unknown_items)
        .sum();
    let checks_unknown = checks::without_a_known_result(&weeks.opened.this)
        + checks::without_a_known_result(&weeks.of_lanes.this);
    let without_an_id = weeks.sessions.lane_sessions_without_an_id();
    let another_way = weeks.derived_another_way;
    let gaps: Vec<String> = [
        (in_part > 0).then(|| {
            format!("sessions with facts wf could not read: {in_part}")
        }),
        not_known(checks_unknown, unknown_items, broken_lines),
        left_out(weeks, without_an_id),
        (another_way > 0).then(|| {
            format!("sessions read by another version of wf or with other checks named, which may not compare: {another_way}")
        }),
    ]
    .into_iter()
    .flatten()
    .collect();
    let figures = [weeks
        .opened
        .figure("sessions wf could read only in part", read_in_part)
        .to_do_if_up(SEE_WHAT)];
    let mut told = SectionTold::with_changes_in(&figures, Vec::new())?;
    let changes = told.lines.iter().flatten().cloned();
    told.lines = super::at_most_three(changes.chain(gaps).collect());
    told.whole = json!({
        "figures": figures,
        "sessions_read_in_part": in_part,
        "checks_without_a_known_result": checks_unknown,
        "items_of_a_new_kind": unknown_items,
        "broken_lines": broken_lines,
        "sessions_without_a_time": weeks.without_a_time,
        "lane_sessions_without_an_id": without_an_id,
        "derived_another_way": another_way,
        "left_out_on_request": weeks.sessions.left_out_on_request(),
    });
    Ok(told)
}
