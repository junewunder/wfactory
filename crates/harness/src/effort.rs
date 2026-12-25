use wf::{Effort, Factory, shell_join};

use crate::providers;

pub const OF_CLAUDE: Effort = Effort::High;
pub const OF_CODEX: Option<Effort> = None;

const FACTORY: &str = "wfactory";
const NO_LONGER_READ: [(&str, &str); 2] = [
    ("WFACTORY_CLAUDE_EFFORT", "default"),
    ("WFACTORY_CODEX_EFFORT", "codex"),
];

pub fn register(factory: Factory) -> Factory {
    factory.refuses_up_when(|| {
        why_up_is_refused(|name| {
            std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
        })
    })
}

fn why_up_is_refused(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    let set: Vec<(&str, &str, String)> = NO_LONGER_READ
        .into_iter()
        .filter_map(|(name, worker)| Some((name, worker, var(name)?)))
        .collect();
    if set.is_empty() {
        return None;
    }
    let names: Vec<&str> = set.iter().map(|(name, ..)| *name).collect();
    let without_them = || {
        let unset = names.iter().flat_map(|name| ["-u", *name]);
        ["env"].into_iter().chain(unset).chain([FACTORY])
    };
    let let_go = || names.iter().flat_map(|name| ["--change-setting", *name]);
    let has_codex = var(providers::MODEL).is_some();
    let mut efforts = set
        .iter()
        .filter(|(_, worker, _)| has_codex || *worker != providers::Provider::Codex.name())
        .map(|(_, worker, value)| {
            let effort = value.parse().map_or("EFFORT", Effort::name);
            ["--effort", effort, "--worker", *worker, "--note", "WHY"]
        });
    let command = |words: Vec<&str>| {
        let words: Vec<String> = words.into_iter().map(String::from).collect();
        format!("\n  {}", shell_join(&words))
    };
    let up = without_them()
        .chain(["up"])
        .chain(let_go())
        .chain(efforts.next().into_iter().flatten());
    let mut told = format!(
        "up changed nothing: this shell sets {}, which this factory no longer reads. An effort is a setting of the run now. Run this instead, with what else you gave up:{}",
        names.join(" and "),
        command(up.collect())
    );
    for effort in efforts {
        let set = without_them().chain(["settings", "set"]).chain(effort);
        told.push_str("\nThen, once the run is open:");
        told.push_str(&command(set.collect()));
    }
    Some(told)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(set: &[(&str, &str)]) -> Option<String> {
        why_up_is_refused(|asked| {
            let (_, value) = set.iter().find(|(name, _)| *name == asked)?;
            Some((*value).to_owned())
        })
    }

    #[test]
    fn a_shell_that_sets_neither_variable_is_let_through() {
        assert_eq!(refused(&[]), None);
        assert_eq!(refused(&[(providers::MODEL, "test-model")]), None);
    }

    #[test]
    fn each_variable_is_answered_with_the_command_that_sets_its_effort() {
        let [(claude, _), (codex, _)] = NO_LONGER_READ;
        let model = (providers::MODEL, "test-model");
        for (set, commands) in [
            (
                &[(claude, "medium")][..],
                &[
                    "\n  env -u WFACTORY_CLAUDE_EFFORT wfactory up --change-setting WFACTORY_CLAUDE_EFFORT --effort medium --worker default --note WHY",
                ][..],
            ),
            (
                &[(codex, "xhigh"), model],
                &[
                    "\n  env -u WFACTORY_CODEX_EFFORT wfactory up --change-setting WFACTORY_CODEX_EFFORT --effort xhigh --worker codex --note WHY",
                ],
            ),
            (
                &[(claude, "hihg"), (codex, "low"), model],
                &[
                    "\n  env -u WFACTORY_CLAUDE_EFFORT -u WFACTORY_CODEX_EFFORT wfactory up --change-setting WFACTORY_CLAUDE_EFFORT --change-setting WFACTORY_CODEX_EFFORT --effort EFFORT --worker default --note WHY",
                    "\n  env -u WFACTORY_CLAUDE_EFFORT -u WFACTORY_CODEX_EFFORT wfactory settings set --effort low --worker codex --note WHY",
                ],
            ),
        ] {
            let told = refused(set).unwrap_or_default();
            for command in commands {
                assert!(told.contains(command), "{told}");
            }
        }
    }

    #[test]
    fn no_command_names_the_codex_worker_where_the_factory_has_none() {
        let [_, (codex, _)] = NO_LONGER_READ;
        let told = refused(&[(codex, "low")]).unwrap_or_default();
        assert!(told.contains(codex) && !told.contains("--worker"), "{told}");
    }
}
