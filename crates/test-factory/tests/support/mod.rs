use wf::{Ask, MustRunTests, RunCheck, SignedDuration, WhenRedAtBase};

pub fn check(name: &str, red_at_base: Option<WhenRedAtBase>) -> RunCheck {
    RunCheck {
        name: name.to_owned(),
        command: vec![format!("./{name}")],
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base,
        must_run_tests: MustRunTests::OnATarget,
    }
}

pub fn ask(prompt: &str) -> Ask {
    Ask {
        prompt: prompt.to_owned(),
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: Vec::new(),
        may_start: Vec::new(),
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    }
}
