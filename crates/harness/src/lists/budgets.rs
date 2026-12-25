use std::collections::{BTreeMap, BTreeSet};

pub const FILE: &str = "xtask/test_budgets.toml";
pub const FILES: [&str; 2] = [FILE, "xtask/test_services.toml"];

const MOST_TOGETHER: &str = "most_together";

type Budgets = BTreeMap<String, u32>;

pub fn merged(sides: [&str; 3], is_a_file: impl Fn(&str) -> bool) -> Option<String> {
    let [base, ancestor, pr] = sides.map(read);
    let [base, ancestor, pr] = [base?, ancestor?, pr?];
    let tests: BTreeSet<&String> = base.keys().chain(pr.keys()).collect();
    let merged = tests
        .into_iter()
        .filter(|test| *test == MOST_TOGETHER || is_a_file(test))
        .filter_map(|test| {
            let [base, ancestor, pr] = [&base, &ancestor, &pr].map(|side| side.get(test).copied());
            let both_changed = if test == MOST_TOGETHER {
                Ord::min
            } else {
                Ord::max
            };
            Some((test.clone(), budget([base, ancestor, pr], both_changed)?))
        })
        .collect();
    Some(written(&merged))
}

fn budget(
    [base, ancestor, pr]: [Option<u32>; 3],
    both_changed: fn(u32, u32) -> u32,
) -> Option<u32> {
    if base == ancestor {
        pr
    } else if pr == ancestor {
        base
    } else {
        match (base, pr) {
            (Some(base), Some(pr)) => Some(both_changed(base, pr)),
            _ => base.or(pr),
        }
    }
}

fn read(text: &str) -> Option<Budgets> {
    let budgets: Budgets = toml::from_str(text).ok()?;
    let written = written(&budgets);
    let nothing_else: BTreeSet<&str> = written.lines().collect();
    text.lines()
        .all(|line| nothing_else.contains(line))
        .then_some(budgets)
}

fn written(budgets: &Budgets) -> String {
    let mut files = budgets.clone();
    let most = files.remove(MOST_TOGETHER);
    files
        .iter()
        .map(|(test, seconds)| format!("\"{test}\" = {seconds}\n"))
        .chain(most.map(|most| format!("{MOST_TOGETHER} = {most}\n")))
        .collect()
}
