use wf::{MustRunTests, RunCheck, SignedDuration};

pub fn check() -> RunCheck {
    RunCheck {
        name: String::from("review_finding_e24006fe"),
        command: vec![String::from(
            "REPLACE THIS: a program, and each of its arguments, that fails when a reviewer would find: the new branch has no test that fails without it",
        )],
        time_limit: SignedDuration::from_mins(10),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    }
}
