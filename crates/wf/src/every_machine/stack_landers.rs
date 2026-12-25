use serde::Serialize;

use super::doing::{Doing, LandsStacks};
use super::needs::Who;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Wrong {
    None,
    NoneThatIsKnown,
    Several,
}

#[derive(Debug, Serialize)]
pub(super) struct StackLanders {
    on: Vec<String>,
    not_known_on: Vec<String>,
    wrong: Option<Wrong>,
}

impl StackLanders {
    pub(super) fn of<'a>(
        machines: impl Iterator<Item = (&'a str, Option<Doing>)>,
        factory_names_one: bool,
    ) -> StackLanders {
        let (mut on, mut not_known_on) = (Vec::new(), Vec::new());
        for (name, doing) in machines {
            match doing.map_or(LandsStacks::NotSaid, |doing| doing.lands_stacks) {
                LandsStacks::Runs | LandsStacks::IsDown => on.push(name.to_owned()),
                LandsStacks::NotSaid => not_known_on.push(name.to_owned()),
                LandsStacks::No => {}
            }
        }
        let wrong = match (on.len(), not_known_on.is_empty()) {
            (0, _) if !factory_names_one => None,
            (0, true) => Some(Wrong::None),
            (0, false) => Some(Wrong::NoneThatIsKnown),
            (1, _) => None,
            _ => Some(Wrong::Several),
        };
        StackLanders {
            on,
            not_known_on,
            wrong,
        }
    }

    pub(super) fn line(&self, factory: &str) -> Option<String> {
        const NOT_SHOWN: &str = "One started by hand, outside a run, is not seen here";
        Some(match self.wrong? {
            Wrong::None => format!(
                "no machine has the stack lander, so finished pull requests do not land: {factory} --machine NAME up --stack-lander has the run there keep it. {NOT_SHOWN}\n"
            ),
            Wrong::NoneThatIsKnown => format!(
                "no machine is known to have the stack lander, and {} did not say. {NOT_SHOWN}\n",
                self.not_known_on.join(", ")
            ),
            Wrong::Several => {
                let stops: String = self
                    .on
                    .iter()
                    .map(|machine| {
                        let who = Who {
                            factory,
                            machine,
                            ssh: None,
                        };
                        format!("    {} --note WHY\n", who.command(&["stop-merging"]))
                    })
                    .collect();
                format!(
                    "{} machines have a stack lander, and only one should: {}. Stop all but one:\n{stops}",
                    self.on.len(),
                    self.on.join(", ")
                )
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Doing, StackLanders, Wrong};

    fn on(machines: &[(&str, Option<bool>)], factory_names_one: bool) -> StackLanders {
        let now = jiff::Timestamp::UNIX_EPOCH;
        let doing = |has: bool| {
            let line = has.then(|| json!({"running": true}));
            Doing::of(&json!({"stack_lander": line}), now)
        };
        let machines = machines.iter().map(|(name, has)| (*name, has.map(doing)));
        StackLanders::of(machines, factory_names_one)
    }

    #[test]
    fn none_and_more_than_one_are_pointed_out_and_a_silent_machine_may_have_it() {
        let none = on(&[("attic", Some(false))], true);
        assert_eq!(none.wrong, Some(Wrong::None));
        assert!(none.line("toy").unwrap().starts_with("no machine has"));
        let silent = on(&[("attic", Some(false)), ("den", None)], true);
        assert_eq!(silent.wrong, Some(Wrong::NoneThatIsKnown));
        assert!(silent.line("toy").unwrap().contains("den did not say"));
        assert_eq!(
            on(&[("attic", Some(true)), ("den", None)], true).wrong,
            None
        );
        assert_eq!(on(&[("attic", Some(false))], false).wrong, None);
        let two = on(&[("attic", Some(true)), ("den", Some(true))], true);
        assert_eq!(two.wrong, Some(Wrong::Several));
        let line = two.line("toy").unwrap();
        assert!(
            line.contains("toy --machine den stop-merging --note WHY\n"),
            "{line}"
        );
    }
}
