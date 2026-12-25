use std::collections::BTreeMap;

use wf::report::shell::{Pipeline, Ran};

const COUNTS_THROUGH: &str = "for";
const THESE: &str = "in";
const CHANGED_BY_THE_SHELL: [char; 7] = ['$', '`', '{', '*', '?', '[', '~'];

pub struct Counted(BTreeMap<String, Vec<String>>);

impl Counted {
    pub fn in_loops_of(pipelines: &[Pipeline]) -> Counted {
        let mut counted: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut not_known = Vec::new();
        for simple in pipelines.iter().flat_map(|pipeline| &pipeline.commands) {
            let words = simple.program_and_arguments();
            let [COUNTS_THROUGH, name, THESE, values @ ..] = &words[..] else {
                continue;
            };
            if values.is_empty()
                || values
                    .iter()
                    .any(|value| value.contains(CHANGED_BY_THE_SHELL))
            {
                not_known.push((*name).to_owned());
            }
            let values = values.iter().map(|value| (*value).to_owned());
            counted
                .entry((*name).to_owned())
                .or_default()
                .extend(values);
        }
        counted.retain(|name, _| !not_known.contains(name));
        Counted(counted)
    }

    pub fn each_time(&self, ran: &Ran) -> Vec<Ran> {
        let mut every = vec![ran.clone()];
        for (name, values) in &self.0 {
            if ran.args.iter().any(|arg| filled_in(arg, name, "") != *arg) {
                every = every
                    .iter()
                    .flat_map(|ran| values.iter().map(|value| with(ran, name, value)))
                    .collect();
            }
        }
        every
    }
}

fn with(ran: &Ran, name: &str, value: &str) -> Ran {
    let fill = |args: &[String]| args.iter().map(|arg| filled_in(arg, name, value)).collect();
    Ran {
        args: fill(&ran.args),
        args_as_sh_splits_them: fill(&ran.args_as_sh_splits_them),
        ..ran.clone()
    }
}

fn filled_in(arg: &str, name: &str, value: &str) -> String {
    let arg = arg.replace(&format!("${{{name}}}"), value);
    let used = format!("${name}");
    let mut parts = arg.split(&used);
    let mut filled = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let is_a_longer_name =
            part.starts_with(|next: char| next.is_ascii_alphanumeric() || next == '_');
        filled.push_str(if is_a_longer_name { &used } else { value });
        filled.push_str(part);
    }
    filled
}
