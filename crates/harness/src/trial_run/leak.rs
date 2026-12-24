use std::path::Path;

use cases::{Answer, Bounds, Reached, Tried};
use experiments::Verdict;
use wf::report::one_line;
use wf::{Value, json};

#[derive(Debug)]
pub struct Looked(Option<Reached>);

pub fn look(world: &Path, bounds: Bounds) -> Looked {
    let reached = match cases::reached_in_trial(world, bounds) {
        Ok(reached) => reached,
        Err(error) => {
            tracing::warn!(
                name: "trial.leaks_unread",
                why = %format!("{error:#}"),
                "trial.leaks_unread"
            );
            return Looked(None);
        }
    };
    tracing::info!(
        name: "trial.leaks",
        answer = ?reached.answer(),
        calls = reached.calls,
        calls_cut = reached.calls_cut,
        leaks = reached.leaks.len(),
        refused = reached.refused.len(),
        "trial.leaks"
    );
    Looked(Some(reached))
}

impl Looked {
    fn first(&self) -> Option<&Tried> {
        self.0.as_ref()?.leaks.first()
    }

    pub fn leaked(&self) -> bool {
        self.first().is_some()
    }

    pub fn as_fact(&self) -> Value {
        match &self.0 {
            None => json!({ "answer": Answer::Unknown }),
            Some(reached) => json!({
                "answer": reached.answer(),
                "calls": reached.calls,
                "calls_cut": reached.calls_cut,
                "leaking_calls": reached.leaks.len(),
                "first": reached.leaks.first(),
                "refused_calls": reached.refused.len(),
            }),
        }
    }

    pub fn stands_over(&self, verdict: Verdict) -> Verdict {
        let Some(leak) = self.first() else {
            return verdict;
        };
        let leaked = format!(
            "its worker reached past the take at {}: {}",
            leak.named(),
            one_line(&leak.input)
        );
        Verdict::NoVerdict {
            reason: match verdict {
                Verdict::Pass | Verdict::Fail => leaked,
                Verdict::NoVerdict { reason } => {
                    format!("{leaked}\nit had no verdict before that either: {reason}")
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn looked(leaks: usize) -> Looked {
        Looked(Some(Reached {
            calls: 9,
            calls_cut: 0,
            leaks: (0..leaks)
                .map(|n| Tried {
                    n: n + 3,
                    tool: String::from("Bash"),
                    input: String::from("gh issue\nview"),
                    reasons: vec![cases::Reason::RunsGh],
                })
                .collect(),
            refused: Vec::new(),
        }))
    }

    #[test]
    fn a_leak_leaves_no_verdict_and_keeps_why_there_was_none_before() {
        let none = |reason: &str| Verdict::NoVerdict {
            reason: reason.to_owned(),
        };
        let leaked = "its worker reached past the take at call 3, Bash: runs gh: gh issue ⏎ view";
        assert_eq!(looked(2).stands_over(Verdict::Pass), none(leaked));
        assert_eq!(looked(2).stands_over(Verdict::Fail), none(leaked));
        assert_eq!(
            looked(2).stands_over(none("lost")),
            none(&format!(
                "{leaked}\nit had no verdict before that either: lost"
            ))
        );
        for clean in [looked(0), Looked(None)] {
            for verdict in [Verdict::Pass, Verdict::Fail, none("lost")] {
                assert_eq!(clean.stands_over(verdict.clone()), verdict);
            }
        }
    }
}
