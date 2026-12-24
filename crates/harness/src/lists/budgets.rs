use std::collections::{BTreeMap, BTreeSet};

pub const FILE: &str = "xtask/test_budgets.toml";

type Budgets = BTreeMap<String, u32>;

pub fn merged(sides: [&str; 3], is_a_file: impl Fn(&str) -> bool) -> Option<String> {
    let [base, ancestor, pr] = sides.map(read);
    let [base, ancestor, pr] = [base?, ancestor?, pr?];
    let tests: BTreeSet<&String> = base.keys().chain(pr.keys()).collect();
    let merged = tests
        .into_iter()
        .filter(|test| is_a_file(test))
        .filter_map(|test| {
            let [base, ancestor, pr] = [&base, &ancestor, &pr].map(|side| side.get(test).copied());
            Some((test.clone(), budget(base, ancestor, pr)?))
        })
        .collect();
    Some(written(&merged))
}

fn budget(base: Option<u32>, ancestor: Option<u32>, pr: Option<u32>) -> Option<u32> {
    if base == ancestor {
        pr
    } else if pr == ancestor {
        base
    } else {
        base.max(pr)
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
    budgets
        .iter()
        .map(|(test, seconds)| format!("\"{test}\" = {seconds}\n"))
        .collect()
}
