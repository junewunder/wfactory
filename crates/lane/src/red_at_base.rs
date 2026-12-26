use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tracker::{CommitTree, GATE_BASE_STEP, Tracker};

use crate::check::{CheckRecord, FailureNames, Findings, Judged, RedAtBase, RunCheck};
use crate::keyed::{KeyOf, Keyed};
use crate::session::Candidate;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

#[derive(Serialize)]
struct GateBaseInput<'a> {
    check: &'a str,
    command: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    reads: Option<&'a [String]>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    sees: &'a [String],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    uses: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failures: Option<&'a str>,
    commit: &'a str,
    work_base: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GateBase {
    base: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    known: Option<CheckRecord>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    names_nothing: bool,
}

impl Cx<'_> {
    pub(crate) fn red_at_base(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        run: &RunCheck,
        failed: &CheckRecord,
        findings: Findings,
    ) -> Result<Result<RedAtBase, Findings>, Stop> {
        let input = GateBaseInput {
            check: &run.name,
            command: &run.command,
            reads: run.keyed.as_ref().map(Keyed::patterns),
            sees: run.keyed.as_ref().map_or(&[], Keyed::seen),
            uses: run.keyed.as_ref().map_or_else(Vec::new, Keyed::used_names),
            failures: run.failure_names().map(FailureNames::pattern),
            commit: candidate.commit(),
            work_base: &workspace.base,
        };
        let gate_base: GateBase = self.step(GATE_BASE_STEP, &input, |cx, _| {
            let base = cx.own_changes_start(&workspace.base, candidate.commit())?;
            let known = cx.record_at_base(run, &base)?;
            Ok(GateBase {
                base,
                known,
                names_nothing: names_nothing(run, failed),
            })
        })?;
        let base = gate_base.base;
        if base == candidate.commit() {
            return Ok(Err(findings));
        }
        let at_base = match gate_base.known {
            Some(known) => known,
            None if gate_base.names_nothing => {
                tracing::info!(
                    name: "check.base_skipped",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    check = run.name,
                    commit = candidate.commit(),
                    base,
                    "check.base_skipped"
                );
                return Ok(Err(findings));
            }
            None => self.run_at_base(run, &base, candidate)?,
        };
        let judged = judge(run, failed, &at_base, &base, findings);
        if let Ok(red) = &judged {
            tracing::info!(
                name: "check.red_at_base",
                unit = self.unit.id.0,
                attempt = self.attempt,
                check = red.check,
                commit = candidate.commit(),
                base = red.base,
                "check.red_at_base"
            );
        }
        Ok(judged)
    }

    fn run_at_base(
        &mut self,
        run: &RunCheck,
        base: &str,
        change: &Candidate,
    ) -> Result<CheckRecord, Stop> {
        let at_base = Candidate::of(base.to_owned());
        if let Some(keyed) = &run.keyed {
            return self.check_in_own_tree(&at_base, run, keyed);
        }
        let workspace = self.base_workspace(base)?;
        let record = self.check_the_base_of(change, &workspace, &at_base, run)?;
        self.remove_base_tree(&workspace.path);
        Ok(record)
    }

    fn record_at_base(&mut self, run: &RunCheck, base: &str) -> Result<Option<CheckRecord>, Error> {
        let result: Option<String> = match &run.keyed {
            Some(keyed) => {
                let key = self.key_at(KeyOf::Check, &run.command, keyed, base)?.key;
                self.store
                    .sql()?
                    .query_row(
                        "SELECT effect.result FROM check_run JOIN effect ON effect.id = check_run.effect
                         WHERE check_run.key = ?1 AND check_run.verdict IN ('pass', 'fail')
                         ORDER BY check_run.ended_at DESC, check_run.effect DESC LIMIT 1",
                        params![key],
                        |row| row.get(0),
                    )
                    .optional()?
            }
            None => {
                let tree = self.tree_of(base)?;
                let at = CommitTree {
                    commit: base,
                    tree: &tree,
                };
                let step = Tracker::new(&mut *self.store).verdict_step_at(
                    &run.name,
                    &run.command,
                    at,
                    Some(self.unit.id),
                )?;
                match step {
                    Some(effect) => self.store.sql()?.query_row(
                        "SELECT result FROM effect WHERE id = ?1",
                        params![effect],
                        |row| row.get(0),
                    )?,
                    None => None,
                }
            }
        };
        let Some(result) = result else {
            return Ok(None);
        };
        let Ok(record) = serde_json::from_str::<CheckRecord>(&result) else {
            return Ok(None);
        };
        let names_unknown = run.failure_names().is_some()
            && matches!(record.judged, Judged::Fail { .. })
            && record.failures.is_none();
        Ok((!names_unknown).then_some(record))
    }
}

fn names_nothing(run: &RunCheck, failed: &CheckRecord) -> bool {
    run.failure_names().is_some() && failed.failures.as_ref().is_none_or(Vec::is_empty)
}

fn judge(
    run: &RunCheck,
    failed: &CheckRecord,
    at_base: &CheckRecord,
    base: &str,
    findings: Findings,
) -> Result<RedAtBase, Findings> {
    let base_exit = match &at_base.judged {
        Judged::Fail { exit, .. } => *exit,
        Judged::Pass | Judged::NoVerdict { .. } => return Err(findings),
    };
    let red = |failures: Vec<String>| RedAtBase {
        check: run.name.clone(),
        base: base.to_owned(),
        failures,
    };
    let ours = failed.failures.clone().unwrap_or_default();
    let theirs = at_base.failures.clone().unwrap_or_default();
    if findings.exit.is_none() || base_exit.is_none() {
        return Err(Findings {
            why: format!(
                "{}; it fails at the base {base} too, but a run with no exit code, such as one past its limit, cannot be told from another",
                findings.why
            ),
            ..findings
        });
    }
    if names_nothing(run, failed) {
        return Err(Findings {
            why: format!(
                "{}; it fails at the base {base} too, but its failures pattern names no failure in this change's output, so the change's failures cannot be told from the base's",
                findings.why
            ),
            ..findings
        });
    }
    if run.failure_names().is_some() {
        let added: Vec<&str> = ours
            .iter()
            .filter(|name| !theirs.contains(name))
            .map(String::as_str)
            .collect();
        if added.is_empty() {
            return Ok(red(ours));
        }
        return Err(Findings {
            why: format!(
                "{}; it fails at the base {base} too, but this change adds the failures {}",
                findings.why,
                added.join(", ")
            ),
            ..findings
        });
    }
    if findings.exit == base_exit {
        return Ok(red(Vec::new()));
    }
    Err(Findings {
        why: format!(
            "{}; it fails at the base {base} too, but there with exit {}",
            findings.why,
            base_exit.unwrap_or_default()
        ),
        ..findings
    })
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::judge;
    use crate::check::{CheckRecord, FailureNames, Findings, Judged, RunCheck, WhenRedAtBase};

    fn suite(failures: Option<&str>) -> RunCheck {
        RunCheck {
            name: String::from("suite"),
            command: vec![String::from("suite")],
            time_limit: SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: Some(match failures {
                None => WhenRedAtBase::SameExit,
                Some(pattern) => WhenRedAtBase::NoNewFailures(
                    FailureNames::new(pattern).unwrap_or_else(|error| unreachable!("{error}")),
                ),
            }),
            must_run_tests: crate::MustRunTests::OnATarget,
        }
    }

    fn failed(exit: i32, failures: Option<&[&str]>) -> CheckRecord {
        CheckRecord {
            failures: failures.map(|names| names.iter().map(|name| String::from(*name)).collect()),
            ..CheckRecord::of(
                &suite(None),
                String::from("tree"),
                Judged::Fail {
                    exit: Some(exit),
                    why: format!("exit {exit}"),
                },
                None,
            )
        }
    }

    fn findings(exit: i32) -> Findings {
        Findings {
            check: String::from("suite"),
            exit: Some(exit),
            why: format!("exit {exit}"),
            what_failed: None,
            output_tail: String::new(),
        }
    }

    #[test]
    fn without_failure_names_the_same_exit_at_the_base_passes_and_another_exit_fails() {
        let run = suite(None);
        let red = judge(
            &run,
            &failed(1, None),
            &failed(1, None),
            "base",
            findings(1),
        );
        assert!(red.is_ok_and(|red| red.base == "base" && red.failures.is_empty()));
        let Err(kept) = judge(
            &run,
            &failed(2, None),
            &failed(1, None),
            "base",
            findings(2),
        ) else {
            unreachable!("a different exit at the base is not the same failure");
        };
        assert_eq!(
            kept.why,
            "exit 2; it fails at the base base too, but there with exit 1"
        );
    }

    #[test]
    fn with_failure_names_only_failures_the_base_has_pass() {
        let run = suite(Some("FAILED (.+)"));
        let ours = failed(1, Some(&["a"]));
        let theirs = failed(1, Some(&["a", "b"]));
        assert!(judge(&run, &ours, &theirs, "base", findings(1)).is_ok());
        let ours = failed(1, Some(&["a", "c"]));
        let Err(kept) = judge(&run, &ours, &theirs, "base", findings(1)) else {
            unreachable!("c fails only on the change");
        };
        assert!(kept.why.ends_with("adds the failures c"), "{}", kept.why);
    }

    #[test]
    fn a_run_with_no_exit_code_or_no_named_failure_keeps_the_failure() {
        let timed_out = CheckRecord {
            judged: Judged::Fail {
                exit: None,
                why: String::from("ran past its limit of 1m"),
            },
            ..failed(1, None)
        };
        let past_its_limit = Findings {
            exit: None,
            ..findings(1)
        };
        assert!(judge(&suite(None), &timed_out, &timed_out, "base", past_its_limit).is_err());
        let named = suite(Some("FAILED (.+)"));
        assert!(
            judge(
                &named,
                &failed(101, Some(&[])),
                &failed(101, Some(&[])),
                "base",
                findings(101)
            )
            .is_err()
        );
    }

    #[test]
    fn a_base_that_passes_or_gives_no_verdict_keeps_the_failure() {
        let run = suite(None);
        let passed = CheckRecord::of(&run, String::from("tree"), Judged::Pass, None);
        assert_eq!(
            judge(&run, &failed(1, None), &passed, "base", findings(1)),
            Err(findings(1))
        );
    }

    #[test]
    fn failure_names_come_from_the_first_group_or_else_the_whole_match() {
        let output = "test a ... FAILED\ntest b ... ok\r\ntest c ... FAILED\r\ntest a ... FAILED\n";
        let grouped = FailureNames::new(r"^test (\S+) \.\.\. FAILED$")
            .unwrap_or_else(|error| unreachable!("{error}"));
        assert_eq!(
            grouped.named_in(output.as_bytes()).ok(),
            Some(vec![String::from("a"), String::from("c")])
        );
        let whole = FailureNames::new(r"test \S+ \.\.\. FAILED")
            .unwrap_or_else(|error| unreachable!("{error}"));
        assert_eq!(
            whole.named_in(output.as_bytes()).ok(),
            Some(vec![
                String::from("test a ... FAILED"),
                String::from("test c ... FAILED")
            ])
        );
    }

    #[test]
    fn a_failures_pattern_that_does_not_parse_says_what_it_is_for() {
        let Err(error) = FailureNames::new("(") else {
            unreachable!("an open group does not parse");
        };
        assert!(
            error.to_string().contains("names a check's failures"),
            "{error}"
        );
    }
}
