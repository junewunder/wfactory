use std::path::Path;

use proof::{BASE_TESTS, NEW_TESTS, table_file_name};
use serde::{Deserialize, Serialize};
use wf::{
    Candidate, Cx, Gathered, Judged, Measured, ReviewAsk, RunCheck, SignedDuration, Stop, Workspace,
};

pub const LABEL: &str = "wf-prove";
pub const BASE_TESTS_GATHERED: &str = "base-tests.txt";
pub const SINCE_REVIEW_GATHERED: &str = "tests-since-review.txt";

const COMPARED_WITH: &str = "test_proofs_base";
const TABLES: &str = "test_proofs";
const NEW_TESTS_SINCE_REVIEW: &str = "new-tests-since-review";
const COMPARED_WITH_REVIEWED: &str = "test_proof_since_review_check";
const TABLE_SINCE_REVIEW: &str = "test_proof_since_review";
const BASE_MOVED: &str = "where the unit's changes begin moved since the review, so a test the branch it lands on brought in could be counted";
const RUNS_THE_TESTS: [&str; 4] = ["cargo", "test", "--workspace", "--no-fail-fast"];
const NEW_TESTS_RUNS: i32 = 2;
const BASE_TESTS_RUNS: i32 = 1;
const SAYS_NO: i32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    pub name: &'static str,
    pub judged: Judged,
    pub table: String,
}

pub struct TestProofs {
    pub new_tests: Proof,
    pub base_tests: Proof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinceReview {
    pub reviewed: String,
    pub commit: String,
    pub proof: Proof,
}

#[derive(Serialize, Deserialize)]
struct Tables {
    new_tests: Option<String>,
    base_tests: Option<String>,
}

pub fn measure(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    candidate: &Candidate,
) -> Result<TestProofs, Stop> {
    let commit = candidate.commit();
    let span = tracing::info_span!(
        "test_proofs",
        unit = cx.unit().0,
        attempt = cx.attempt(),
        commit
    );
    let _entered = span.enter();
    let repo = cx.repo().clone();
    let checks = cx.observe(workspace, COMPARED_WITH, |tree| -> wf::anyhow::Result<_> {
        let base = repo.own_changes_start(&tree.base, commit)?;
        let factory = os::executable()?;
        let tables_in = lane::gathered_dir(&tree.path);
        Ok(
            [(NEW_TESTS, NEW_TESTS_RUNS), (BASE_TESTS, BASE_TESTS_RUNS)].map(|(proof, runs)| {
                RunCheck {
                    name: proof.to_owned(),
                    ..check(&factory, proof, runs, &base, &tables_in)
                }
            }),
        )
    })?;
    let measured = cx.measure(workspace, &checks)?;
    let tables = cx.observe(workspace, TABLES, |tree| -> std::io::Result<_> {
        let tables_in = lane::gathered_dir(&tree.path);
        let read = |proof| table_at(&tables_in.join(table_file_name(proof, commit)));
        Ok(Tables {
            new_tests: read(NEW_TESTS)?,
            base_tests: read(BASE_TESTS)?,
        })
    })?;
    Ok(TestProofs {
        new_tests: Proof::read(NEW_TESTS, commit, &measured, tables.new_tests),
        base_tests: Proof::read(BASE_TESTS, commit, &measured, tables.base_tests),
    })
}

pub fn measure_since_review(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    candidate: &Candidate,
    reviewed: &str,
) -> Result<SinceReview, Stop> {
    let commit = candidate.commit();
    let span = tracing::info_span!(
        "test_proof_since_review",
        unit = cx.unit().0,
        attempt = cx.attempt(),
        commit,
        reviewed
    );
    let _entered = span.enter();
    let repo = cx.repo().clone();
    let check = cx.observe(
        workspace,
        COMPARED_WITH_REVIEWED,
        |tree| -> wf::anyhow::Result<_> {
            let began = |at| repo.own_changes_start(&tree.base, at);
            if began(reviewed)? != began(commit)? {
                return Ok(None);
            }
            let tables_in = lane::gathered_dir(&tree.path);
            remove_table(&tables_in.join(table_file_name(NEW_TESTS, commit)))?;
            Ok(Some(RunCheck {
                name: NEW_TESTS_SINCE_REVIEW.to_owned(),
                ..check(
                    &os::executable()?,
                    NEW_TESTS,
                    NEW_TESTS_RUNS,
                    reviewed,
                    &tables_in,
                )
            }))
        },
    )?;
    let proof = match check {
        None => Proof {
            name: NEW_TESTS_SINCE_REVIEW,
            judged: Judged::NoVerdict {
                why: BASE_MOVED.to_owned(),
            },
            table: String::new(),
        },
        Some(check) => {
            let measured = cx.measure(workspace, &[check])?;
            let table = cx.observe(workspace, TABLE_SINCE_REVIEW, |tree| {
                table_at(&lane::gathered_dir(&tree.path).join(table_file_name(NEW_TESTS, commit)))
            })?;
            Proof::read(NEW_TESTS_SINCE_REVIEW, commit, &measured, table)
        }
    };
    Ok(SinceReview {
        reviewed: reviewed.to_owned(),
        commit: commit.to_owned(),
        proof,
    })
}

fn check(factory: &Path, proof: &str, runs: i32, base: &str, tables_in: &Path) -> RunCheck {
    RunCheck {
        command: command(factory, proof, base, tables_in),
        time_limit: time_limit(runs),
        ..crate::stack_gate()
    }
}

fn command(factory: &Path, proof: &str, base: &str, tables_in: &Path) -> Vec<String> {
    [
        &factory.to_string_lossy(),
        "proof",
        proof,
        "--base",
        base,
        "--table-in",
        &tables_in.to_string_lossy(),
        "--",
    ]
    .into_iter()
    .chain(RUNS_THE_TESTS)
    .map(String::from)
    .collect()
}

fn time_limit(runs: i32) -> SignedDuration {
    crate::check().time_limit * runs
}

fn table_at(path: &Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(table) => Ok(Some(table)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn remove_table(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

pub fn answer_on(commit: &str, measured: &Measured) -> Judged {
    if measured.commit != commit {
        return Judged::NoVerdict {
            why: format!("measured {} instead of {commit}", measured.commit),
        };
    }
    match &measured.judged {
        Judged::Fail { exit, why } if *exit != Some(SAYS_NO) => {
            Judged::NoVerdict { why: why.clone() }
        }
        answered => answered.clone(),
    }
}

impl Proof {
    fn read(
        name: &'static str,
        commit: &str,
        measured: &[Measured],
        table: Option<String>,
    ) -> Proof {
        let judged = match measured.iter().find(|one| one.check == name) {
            Some(one) => answer_on(commit, one),
            None => Judged::NoVerdict {
                why: format!("{name} was not measured"),
            },
        };
        let judged = match (judged, &table) {
            (Judged::Pass | Judged::Fail { .. }, None) => Judged::NoVerdict {
                why: String::from("it ended without a table of what it found"),
            },
            (judged, _) => judged,
        };
        Proof {
            name,
            judged,
            table: table.unwrap_or_default(),
        }
    }
}

impl TestProofs {
    pub fn findings(&self) -> Option<String> {
        matches!(self.new_tests.judged, Judged::Fail { .. }).then(|| {
            format!(
                "The gate passed, but no test this change adds fails without the change, so none shows that the change works. Add or edit a test so that it still builds with your changes outside the tests taken back, fails there, and passes with them. Rerun the gate. What each new test did:\n{}",
                self.new_tests.table
            )
        })
    }

    pub fn gather_base_tests(
        &self,
        cx: &mut Cx<'_>,
        workspace: &Workspace,
    ) -> Result<Option<Gathered>, Stop> {
        let table = &self.base_tests.table;
        if table.is_empty() {
            return Ok(None);
        }
        cx.gather(workspace, BASE_TESTS_GATHERED, |_| {
            Ok::<_, String>(table.clone())
        })
        .map(Some)
    }
}

impl SinceReview {
    pub fn answer(&self) -> &'static str {
        match self.proof.judged {
            Judged::Pass => "a test added since the review fails on the code it read",
            Judged::Fail { .. } => "no test added since the review fails on the code it read",
            Judged::NoVerdict { .. } => "no verdict",
        }
    }

    pub fn detail(&self) -> String {
        match &self.proof.judged {
            Judged::Pass | Judged::Fail { .. } => self.proof.table.clone(),
            Judged::NoVerdict { why } => format!("{why}\n{}", self.proof.table),
        }
    }

    fn to_text(&self) -> String {
        format!(
            "A review of {} asked for a fix. The harness asked whether a test added since then, as of {}, passes there and fails on the code that review read.\n\nAnswer: {}.\n\n{}\n\nAbove, \"the change\" is what was changed since that review. A test that was only edited is not counted as added. Some findings cannot be tested, so nothing is refused over this answer.\n",
            self.reviewed,
            self.commit,
            self.answer(),
            self.detail().trim_end()
        )
    }

    pub fn gather(&self, cx: &mut Cx<'_>, workspace: &Workspace) -> Result<Gathered, Stop> {
        cx.gather(workspace, SINCE_REVIEW_GATHERED, |_| {
            Ok::<_, String>(self.to_text())
        })
    }
}

pub fn shown_to_the_reviewer(mut ask: ReviewAsk, base_tests: Option<Gathered>) -> ReviewAsk {
    if let Some(table) = base_tests {
        ask.prompt.push_str(&format!(
            " {} says how each test the change edited or removed does as it was before, on the changed source. One that no longer passes can be right: check that the assignment asks for the behavior it covered to change.",
            table.name()
        ));
        ask.read_first.push(table);
    }
    ask
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(judged: Judged) -> [Measured; 1] {
        [Measured {
            check: NEW_TESTS.into(),
            commit: "c1".into(),
            tree: None,
            judged,
            output_tail: None,
        }]
    }

    fn sent_back(commit: &str, judged: Judged, table: Option<&str>) -> Option<String> {
        let new_tests = Proof::read(
            NEW_TESTS,
            commit,
            &measured(judged),
            table.map(String::from),
        );
        let base_tests = Proof::read(BASE_TESTS, commit, &[], None);
        assert!(matches!(base_tests.judged, Judged::NoVerdict { .. }));
        TestProofs {
            new_tests,
            base_tests,
        }
        .findings()
    }

    #[test]
    fn only_a_table_that_says_no_about_this_candidate_sends_work_back() {
        let says_no = |exit| Judged::Fail {
            exit,
            why: "ended".into(),
        };
        let table = Some("tests/it.rs: holds: passes either way\n");
        let findings = sent_back("c1", says_no(Some(1)), table).unwrap_or_default();
        assert!(findings.ends_with("holds: passes either way\n"));
        for (commit, judged, table) in [
            ("c1", Judged::Pass, table),
            ("c1", says_no(None), table),
            ("c1", says_no(Some(2)), table),
            ("c1", says_no(Some(1)), None),
            ("c2", says_no(Some(1)), table),
        ] {
            assert_eq!(sent_back(commit, judged, table), None);
        }
    }

    #[test]
    fn a_pass_without_a_table_reads_no_verdict() {
        let proof = Proof::read(NEW_TESTS, "c1", &measured(Judged::Pass), None);
        assert!(matches!(proof.judged, Judged::NoVerdict { .. }));
    }

    #[test]
    fn a_proof_waits_for_the_stack_gates_memory_and_has_a_gates_time_for_each_run() {
        assert_eq!(
            [NEW_TESTS_RUNS, BASE_TESTS_RUNS].map(time_limit),
            [60, 30].map(SignedDuration::from_mins)
        );
        assert!(crate::stack_gate().memory_needed.is_some());
    }
}
