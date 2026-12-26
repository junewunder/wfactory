use super::{Counted, Figure, Group, Section, SectionTold, Weeks};
use crate::check::Checks;
use crate::facts::Facts;

pub const SECTION: Section = Section {
    name: "checks",
    tell,
};
const SEE_WHICH: &str =
    "see which sessions had failed checks, under CHECKS in facts list --since 7d";

fn of_each(sessions: &[Facts]) -> impl Iterator<Item = &Checks> + Clone {
    sessions.iter().filter_map(|facts| facts.checks.as_ref())
}

fn sum(sessions: &[Facts], of: fn(&Checks) -> u64) -> usize {
    let sum = of_each(sessions).map(of).sum::<u64>();
    usize::try_from(sum).unwrap_or(usize::MAX)
}

fn failed(sessions: &[Facts]) -> Counted {
    Counted::part(
        sum(sessions, |checks| checks.failed),
        sum(sessions, |checks| checks.failed + checks.passed),
    )
}

fn failed_and_none_passed(sessions: &[Facts]) -> Counted {
    let with_a_failure = of_each(sessions).filter(|checks| checks.failed > 0);
    Counted::part(
        with_a_failure
            .clone()
            .filter(|checks| checks.passed == 0)
            .count(),
        with_a_failure.count(),
    )
}

pub fn without_a_known_result(sessions: &[Facts]) -> usize {
    sum(sessions, |checks| checks.unknown)
}

pub fn figures(group: &Group) -> [Figure; 2] {
    [
        group
            .figure("checks that failed", failed)
            .to_do_if_up(SEE_WHICH),
        group
            .figure(
                "sessions with a failed check where none passed",
                failed_and_none_passed,
            )
            .to_do_if_up(SEE_WHICH),
    ]
}

fn tell(weeks: &Weeks<'_>) -> anyhow::Result<SectionTold> {
    SectionTold::changes_in(&figures(&weeks.opened))
}

pub fn in_words(sessions: &[Facts]) -> String {
    let all = failed(sessions);
    if all.of == Some(0) {
        return String::from("no check is known to have passed or failed");
    }
    let without_a_pass = failed_and_none_passed(sessions);
    let mut words = format!("{all} checks failed");
    if let Some(with_a_failure) = without_a_pass.of.filter(|sessions| *sessions > 0) {
        words.push_str(&format!(
            ", and a check passed in {} of the {with_a_failure} sessions with a failure",
            with_a_failure - without_a_pass.count
        ));
    }
    words
}
