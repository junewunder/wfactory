use super::entries::{self, Entry};

pub const FILE: &str = "crates/machines/src/lib.rs";
const LIST_OPENS: &str = "machines! {";
const LIST_CLOSES: &str = "}";

struct Split<'a> {
    before: &'a str,
    modules: Vec<Entry>,
    after: &'a str,
}

pub fn has_a_list(text: &str) -> bool {
    text.lines().any(|line| line.trim_end() == LIST_OPENS)
}

pub fn with_one_list(sides: [&str; 3]) -> Option<[String; 3]> {
    let [base, ancestor, pr] = sides.map(split);
    let split = [base?, ancestor?, pr?];
    let merged = entries::merged_entries(split.each_ref().map(|side| side.modules.as_slice()))?;
    let ending = match sides[0].contains("\r\n") {
        true => "\r\n",
        false => "\n",
    };
    let list: String = merged
        .iter()
        .map(|module| format!("    {}{ending}", module.text))
        .collect();
    Some(split.map(|side| format!("{}{list}{}", side.before, side.after)))
}

fn split(text: &str) -> Option<Split<'_>> {
    let mut opened = None;
    let mut modules = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let end = at + line.len();
        match opened {
            None if line.trim_end() == LIST_OPENS => opened = Some(end),
            None => {}
            Some(start) if line.trim_end() == LIST_CLOSES => {
                return Some(Split {
                    before: &text[..start],
                    modules,
                    after: &text[at..],
                });
            }
            Some(_) => {
                let line = line.trim();
                let name = line.strip_prefix("pub mod ")?.strip_suffix(';')?;
                modules.push(Entry {
                    name: name.to_owned(),
                    text: line.to_owned(),
                });
            }
        }
        at = end;
    }
    None
}
