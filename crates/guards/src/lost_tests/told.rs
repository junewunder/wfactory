use std::path::Path;

use wf::first_look::WorkTree;
use wf::guard::Advice;

use super::kept::{How, Lost};

const NAMED_AT_MOST: usize = 60;
pub const WHAT_TO_DO: &str = "If that was meant, tell the person in your answer which tests and why. If the tests only stood in the way, put them back and mend the code.";

pub fn advice_on(lost: &[Lost]) -> Option<Advice> {
    if lost.is_empty() {
        return None;
    }
    let mut may_name = NAMED_AT_MOST;
    let mut left_out = 0;
    let mut lines = Vec::new();
    for lost in lost {
        let named = &lost.tests[..lost.tests.len().min(may_name)];
        may_name -= named.len();
        left_out += lost.tests.len() - named.len();
        if named.is_empty() && !lost.tests.is_empty() {
            continue;
        }
        let named: Vec<String> = named.iter().map(|name| format!("`{name}`")).collect();
        lines.push(line(lost, &named.join(", ")));
    }
    if left_out > 0 {
        lines.push(format!("- and {left_out} more tests"));
    }
    Some(Advice {
        reason: format!(
            "After this call, these tests are switched off, emptied or gone:\n{}\nNothing else tells the person of them.",
            lines.join("\n")
        ),
        instead: String::from(WHAT_TO_DO),
    })
}

fn line(Lost { how, file, .. }: &Lost, named: &str) -> String {
    let file = in_its_checkout(file);
    match how {
        How::SwitchedOff { by } => format!("- {file}: switched off by `{by}`: {named}"),
        How::Emptied => format!("- {file}: left with an empty body: {named}"),
        How::Removed => format!("- {file}: removed: {named}"),
        How::WithItsFile if named.is_empty() => format!("- {file}: the whole test file is gone"),
        How::WithItsFile => format!("- {file}: the file is gone, and with it: {named}"),
    }
}

fn in_its_checkout(file: &Path) -> String {
    let inside = WorkTree::around(file)
        .and_then(|tree| Some(file.strip_prefix(tree.folder()).ok()?.to_path_buf()));
    inside.as_deref().unwrap_or(file).display().to_string()
}
