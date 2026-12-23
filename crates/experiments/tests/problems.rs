#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use experiments::{New, Records};

const FINGERPRINT: &str =
    "design_fingerprint = \"42f8cb968e905d80ce258b14867f147f0f8980fc4059b75b5f5995c3cf0aeff9\"\n";
const CONCLUSION: &str = "outcome = \"refuted\"\nlearned = [\"it did not help\"]\nuncertain = \"why\"\nnext = \"stop\"\n";

struct Tree {
    dir: tempfile::TempDir,
}

impl Tree {
    fn of(files: &[(&str, String)]) -> Tree {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().join("experiments");
        std::fs::create_dir(&directory).unwrap();
        for (id, text) in files {
            std::fs::write(directory.join(format!("{id}.toml")), text).unwrap();
        }
        Tree { dir }
    }

    fn records(&self) -> Records {
        Records::of_checkout(self.dir.path())
    }

    fn problems(&self) -> Vec<String> {
        self.records()
            .all()
            .err()
            .map(|problems| problems.0.iter().map(ToString::to_string).collect())
            .unwrap_or_default()
    }
}

fn with_status(id: &str, name: &str, status: &str, more: &str) -> String {
    format!(
        "id = \"{id}\"\nname = \"{name}\"\nstatus = \"{status}\"\ngoal = \"#12\"\nquestion = \"Does it help?\"\n{more}"
    )
}

fn open(id: &str, name: &str, more: &str) -> String {
    with_status(id, name, "open", more)
}

fn child_of(parent: &str) -> String {
    format!("[parent]\nid = \"{parent}\"\nrelation = \"extends\"\n")
}

#[track_caller]
fn refused(files: &[(&str, String)], file: &str, says: &[&str]) {
    let problems = Tree::of(files).problems();
    assert_eq!(problems.len(), 1, "{problems:#?}");
    for part in [&[&*format!("experiments/{file}.toml")], says].concat() {
        assert!(problems[0].contains(part), "{part}: {}", problems[0]);
    }
}

#[test]
fn a_checkout_without_experiments_and_one_that_keeps_every_rule_have_no_problem() {
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(Records::of_checkout(empty.path()).all().unwrap(), []);
    let kept = Tree::of(&[
        (
            "E-001",
            open("E-001", "One", "former_names = [\"one\", \"Uno\"]\n"),
        ),
        (
            "E-002",
            with_status(
                "E-002",
                "Two",
                "closed",
                &format!("{CONCLUSION}{}", child_of("E-001")),
            ),
        ),
        (
            "E-003",
            with_status(
                "E-003",
                "Three",
                "running",
                &format!("{FINGERPRINT}{}", child_of("E-001")),
            ),
        ),
    ]);
    assert_eq!(kept.problems(), [""; 0]);
}

#[test]
fn a_hand_written_record_whose_id_is_not_its_file_name_is_refused() {
    refused(
        &[
            ("E-001", open("E-001", "One", "")),
            ("E-002", open("E-003", "Two", "")),
        ],
        "E-002",
        &["says its id is E-003", "correct the id or the file's name"],
    );
}

#[test]
fn a_gap_is_refused_wherever_it_is_with_advice_to_close_as_abandoned() {
    refused(
        &[
            ("E-001", open("E-001", "One", "")),
            ("E-003", open("E-003", "Three", "")),
        ],
        "E-002",
        &[
            "E-002.toml is missing while E-003 exists",
            "close it as abandoned",
            "give E-003 the id E-002",
        ],
    );
    refused(
        &[
            ("E-001", open("E-001", "One", "")),
            ("E-004", open("E-004", "Four", "")),
        ],
        "E-002",
        &[
            "E-002.toml to E-003.toml are missing while E-004 exists",
            "restore each deleted record",
            "give E-004 the id E-002",
        ],
    );
    refused(
        &[("E-4294967295", open("E-4294967295", "Last", ""))],
        "E-001",
        &["E-001.toml to E-4294967294.toml are missing"],
    );
}

#[test]
fn a_name_another_record_has_or_had_is_refused_ignoring_case() {
    for (first, second) in [
        (open("E-001", "Nudge", ""), open("E-002", "nUDGE", "")),
        (
            open("E-001", "One", "former_names = [\"Nudge\"]\n"),
            open("E-002", "nudge", ""),
        ),
        (
            open("E-001", "Nudge", ""),
            open("E-002", "Two", "former_names = [\"NUDGE\"]\n"),
        ),
    ] {
        refused(
            &[("E-001", first), ("E-002", second)],
            "E-002",
            &["which E-001 has or had too", "give it a name no other"],
        );
    }
}

#[test]
fn a_parent_that_does_not_exist_is_refused_but_one_that_does_not_parse_exists() {
    refused(
        &[("E-001", open("E-001", "One", &child_of("E-009")))],
        "E-001",
        &[
            "parent E-009, which does not exist",
            "correct the parent's id",
        ],
    );
    refused(
        &[
            ("E-001", String::from("id = ")),
            ("E-002", open("E-002", "Two", &child_of("E-001"))),
        ],
        "E-001",
        &["is not an experiment record"],
    );
}

#[test]
fn a_loop_of_parents_is_refused_once_however_many_lead_into_it() {
    refused(
        &[("E-001", open("E-001", "One", &child_of("E-001")))],
        "E-001",
        &["E-001 -> E-001", "remove the parent"],
    );
    refused(
        &[
            ("E-001", open("E-001", "One", &child_of("E-002"))),
            ("E-002", open("E-002", "Two", &child_of("E-003"))),
            ("E-003", open("E-003", "Three", &child_of("E-002"))),
            ("E-004", open("E-004", "Four", &child_of("E-003"))),
        ],
        "E-002",
        &["E-002 -> E-003 -> E-002"],
    );
}

#[test]
fn a_closed_record_needs_each_part_of_its_conclusion_and_no_other_record_has_one() {
    for line in CONCLUSION.lines() {
        let key = line.split_once(" =").unwrap().0;
        let without = CONCLUSION.replace(&format!("{line}\n"), "");
        refused(
            &[("E-001", with_status("E-001", "One", "closed", &without))],
            "E-001",
            &[
                &format!("closed without its {key}:"),
                "write what is missing",
            ],
        );
        for status in ["open", "running"] {
            let concluded = format!("{FINGERPRINT}{line}");
            refused(
                &[("E-001", with_status("E-001", "One", status, &concluded))],
                "E-001",
                &[
                    &format!("is {status} and already has its {key}:"),
                    "run experiment reopen",
                    "if it never was, remove them",
                ],
            );
        }
    }
    let blank = CONCLUSION
        .replace("it did not help", " ")
        .replace("why", "")
        .replace("stop", "");
    refused(
        &[("E-001", with_status("E-001", "One", "closed", &blank))],
        "E-001",
        &["closed without its learned, uncertain, next:"],
    );
}

#[test]
fn trial_counts_belong_to_the_closing_and_the_arm_name_is_public_text() {
    let counts = r#"[[trial_counts]]
arm = "plain"
trials = 1
passes = 1
fails = 0
no_verdict = 0
sessions = 2
"#;
    for status in ["open", "running"] {
        let early = with_status("E-001", "One", status, &format!("{FINGERPRINT}{counts}"));
        refused(
            &[("E-001", early)],
            "E-001",
            &[
                "already has its trial_counts",
                "run experiment reopen",
                "if it never was, remove them",
            ],
        );
    }
    let usage = "[usage]\ntrials = 1\ntrials_without_usage = 0\ninput_tokens = 17\n";
    let sessions = "sessions_used = 2\n";
    for (present, message) in [
        (format!("{counts}{usage}"), "without its sessions_used:"),
        (format!("{sessions}{usage}"), "without its trial_counts:"),
        (format!("{sessions}{counts}"), "without its usage:"),
        (usage.to_owned(), "without its trial_counts, sessions_used:"),
        (
            format!(
                "{sessions}{counts}{}",
                usage.replace("trials = 1", "trials = 9")
            ),
            "usage.trials = 9, but the trial total across arms is 1",
        ),
        (
            format!(
                "{sessions}{counts}{}",
                usage.replace("input_tokens", "input_token")
            ),
            "unknown field `input_token`",
        ),
    ] {
        let closing = format!("{CONCLUSION}{present}");
        let earlier = format!(
            "[[earlier_closings]]\nreopening_evidence = \"new results\"\n{}",
            closing
                .replace("[trial_counts]", "[earlier_closings.trial_counts]")
                .replace("[usage]", "[earlier_closings.usage]")
        );
        for record in [
            with_status("E-001", "One", "closed", &closing),
            open("E-001", "One", &earlier),
        ] {
            refused(&[("E-001", record)], "E-001", &[message]);
        }
    }
    for (arm, says) in [
        ("/made/up", "path outside the repo in trial_counts"),
        (words(11).as_str(), "11 words in trial_counts"),
    ] {
        let closing = format!(
            "{CONCLUSION}{sessions}{}{usage}",
            counts.replace("plain", arm)
        );
        refused(
            &[("E-001", with_status("E-001", "One", "closed", &closing))],
            "E-001",
            &[says],
        );
    }
}

#[test]
fn an_earlier_closing_is_kept_in_any_state_but_not_with_a_part_missing_or_blank() {
    const EARLIER: &str = "[[earlier_closings]]\noutcome = \"supported\"\nlearned = [\"it helped\"]\nuncertain = \"when\"\nnext = \"wait\"\nreopening_evidence = \"it did not\"\n";
    for (status, more) in [
        ("open", ""),
        ("running", FINGERPRINT),
        ("closed", CONCLUSION),
    ] {
        let record = with_status("E-001", "One", status, &format!("{more}{EARLIER}{EARLIER}"));
        assert_eq!(Tree::of(&[("E-001", record)]).problems(), [""; 0]);
    }
    for (key, text) in [
        ("learned", "it helped"),
        ("uncertain", "when"),
        ("next", "wait"),
        ("reopening_evidence", "it did not"),
    ] {
        let blank = EARLIER.replace(&format!("\"{text}\""), "\" \"");
        refused(
            &[("E-001", open("E-001", "One", &format!("{EARLIER}{blank}")))],
            "E-001",
            &[&format!("number 2 from the top, without its {key}:")],
        );
    }
    for line in EARLIER.lines().skip(1) {
        let key = line.split_once(" =").unwrap().0;
        let without = EARLIER.replace(&format!("{line}\n"), "");
        refused(
            &[("E-001", open("E-001", "One", &without))],
            "E-001",
            &[&format!("missing field `{key}`")],
        );
    }
}

#[test]
fn every_problem_of_a_tree_is_reported_in_one_run() {
    let problems = Tree::of(&[
        ("reminder", open("E-001", "One", "")),
        ("E-001", open("E-001", "One", "stop_rul = \"soon\"\n")),
        ("E-002", open("E-002", "Two", &child_of("E-009"))),
        ("E-004", open("E-004", "two", "next = \"stop\"\n")),
    ])
    .problems();
    let all = problems.join("\n");
    assert_eq!(problems.len(), 6, "{all}");
    for part in [
        "reminder.toml is named for no experiment",
        "`stop_rul`",
        "E-003.toml is missing",
        "E-004.toml has or had the name",
        "E-002.toml has the parent",
        "E-004.toml is open and already has its next",
    ] {
        assert!(all.contains(part), "{part}: {all}");
    }
}

#[test]
fn a_new_experiment_under_a_used_name_is_refused_and_writes_nothing() {
    let tree = Tree::of(&[(
        "E-001",
        open("E-001", "One", "former_names = [\"Nudge\"]\n"),
    )]);
    let refused = tree
        .records()
        .create(&New {
            name: String::from("nudge"),
            question: String::from("Does it help?"),
            goal: "#12".parse().unwrap(),
            parent: None,
            targets: None,
        })
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("One (E-001) once had the name"),
        "{refused}"
    );
    assert_eq!(tree.records().all().unwrap().len(), 1);
}

#[test]
fn a_running_record_without_a_fingerprint_is_refused_and_a_closed_one_that_never_ran_is_not() {
    refused(
        &[("E-001", with_status("E-001", "One", "running", ""))],
        "E-001",
        &[
            "One (E-001) is running without a design_fingerprint",
            "experiment start E-001",
        ],
    );
    let never_ran = Tree::of(&[("E-001", with_status("E-001", "One", "closed", CONCLUSION))]);
    assert_eq!(never_ran.problems(), [""; 0]);
}

const WORD_LIMITS: [(&str, &str, usize); 17] = [
    ("name", "name", 12),
    ("former_names", "former_names (item 1)", 12),
    ("question", "question", 60),
    ("baseline", "baseline", 60),
    ("change", "change", 60),
    ("friction", "friction", 80),
    ("cases", "cases (item 1)", 40),
    ("stop_rule", "stop_rule", 60),
    ("learned", "learned (item 1)", 120),
    ("uncertain", "uncertain", 100),
    ("next", "next", 80),
    ("arms baseline", "arms.baseline", 10),
    ("arms changed", "arms.changed", 10),
    (
        "earlier learned",
        "earlier_closings (item 1) learned (item 1)",
        120,
    ),
    (
        "earlier uncertain",
        "earlier_closings (item 1) uncertain",
        100,
    ),
    ("earlier next", "earlier_closings (item 1) next", 80),
    (
        "earlier reopening_evidence",
        "earlier_closings (item 1) reopening_evidence",
        120,
    ),
];

fn words(count: usize) -> String {
    vec!["word"; count].join(" ")
}

fn closed_with(text_of: impl Fn(&str, usize) -> String) -> String {
    let mut top = String::from(
        "id = \"E-001\"\nstatus = \"closed\"\ngoal = \"#12\"\noutcome = \"refuted\"\n",
    );
    let mut arms = String::from("[arms]\nrepeats = 3\n");
    let mut earlier = String::from("[[earlier_closings]]\noutcome = \"supported\"\n");
    for (key, _, limit) in WORD_LIMITS {
        let text = text_of(key, limit);
        let (table, key) = match key.split_once(' ') {
            Some(("arms", key)) => (&mut arms, key),
            Some((_, key)) => (&mut earlier, key),
            None => (&mut top, key),
        };
        table.push_str(&match key {
            "former_names" | "cases" | "learned" => format!("{key} = [\"{text}\"]\n"),
            _ => format!("{key} = \"{text}\"\n"),
        });
    }
    top + &arms + &earlier
}

#[test]
fn every_text_may_be_as_long_as_its_own_limit_at_once_and_none_a_word_longer() {
    let full = closed_with(|_, limit| words(limit));
    assert_eq!(Tree::of(&[("E-001", full)]).problems(), [""; 0]);
    for (long, field, limit) in WORD_LIMITS {
        let one_more = closed_with(|key, limit| words(limit + usize::from(key == long)));
        refused(
            &[("E-001", one_more)],
            "E-001",
            &[
                &format!(
                    "has {} words in {field}, over the {limit} it may hold",
                    limit + 1
                ),
                "with the trial evidence under the state directory",
            ],
        );
    }
}

#[test]
fn a_long_finding_is_refused_however_short_the_rest_of_the_record_is() {
    let conclusion = CONCLUSION.replace("it did not help", &words(400));
    refused(
        &[("E-001", with_status("E-001", "One", "closed", &conclusion))],
        "E-001",
        &["has 400 words in learned (item 1), over the 120 it may hold"],
    );
}

#[test]
fn a_closing_holds_seven_findings_and_no_more() {
    let with_findings = |count: usize| {
        let findings = vec!["\"it did not help\""; count].join(", ");
        let conclusion = CONCLUSION.replace("\"it did not help\"", &findings);
        with_status("E-001", "One", "closed", &conclusion)
    };
    assert_eq!(Tree::of(&[("E-001", with_findings(7))]).problems(), [""; 0]);
    refused(
        &[("E-001", with_findings(8))],
        "E-001",
        &[
            "has 8 findings in learned, over the 7 a closing may hold",
            "with the trial evidence under the state directory",
        ],
    );
    let earlier = |count: usize| {
        let closed = with_findings(count);
        let (_, conclusion) = closed.split_once("outcome").unwrap();
        let earlier = format!(
            "[[earlier_closings]]\noutcome{conclusion}reopening_evidence = \"it did help\"\n"
        );
        open("E-001", "One", &earlier)
    };
    assert_eq!(Tree::of(&[("E-001", earlier(7))]).problems(), [""; 0]);
    refused(
        &[("E-001", earlier(8))],
        "E-001",
        &["has 8 findings in earlier_closings (item 1) learned, over the 7"],
    );
}

#[test]
fn no_text_names_a_path_outside_the_repo_and_each_may_name_one_inside_it() {
    let inside = closed_with(|key, _| format!("{key} crates/harness/src/main.rs #494"));
    assert_eq!(Tree::of(&[("E-001", inside)]).problems(), [""; 0]);
    for (holder, field, _) in WORD_LIMITS {
        for path in ["/made/up.log", "~/up.log"] {
            let text = closed_with(|key, _| {
                let path = if key == holder { path } else { "up.log" };
                format!("{key} in ({path}).")
            });
            refused(
                &[("E-001", text)],
                "E-001",
                &[
                    &format!(
                        "names 1 path outside the repo in {field}, over the 0 it may hold: {path}."
                    ),
                    "with the trial evidence under the state directory",
                ],
            );
        }
    }
}

#[test]
fn a_fingerprint_is_one_word_and_no_path_even_where_it_is_not_compared() {
    for (written, says) in [
        ("two words", "has 2 words in design_fingerprint, over the 1"),
        (
            "/made/up",
            "names 1 path outside the repo in design_fingerprint",
        ),
    ] {
        let more = format!("design_fingerprint = \"{written}\"\n");
        refused(&[("E-001", open("E-001", "One", &more))], "E-001", &[says]);
    }
}

fn replacing(parent: &str) -> String {
    child_of(parent).replace("extends", "replaces")
}

#[test]
fn a_replaced_record_must_be_closed_and_has_one_replacement() {
    let closed = || ("E-001", with_status("E-001", "One", "closed", CONCLUSION));
    let second = || ("E-002", open("E-002", "Two", &replacing("E-001")));
    assert_eq!(Tree::of(&[closed(), second()]).problems(), [""; 0]);
    for (status, more) in [("open", ""), ("running", FINGERPRINT)] {
        refused(
            &[
                ("E-001", with_status("E-001", "One", status, more)),
                second(),
            ],
            "E-002",
            &[
                &format!("replaces One (E-001), which is {status}"),
                "another relation",
            ],
        );
    }
    refused(
        &[
            closed(),
            second(),
            ("E-003", open("E-003", "Three", &replacing("E-001"))),
        ],
        "E-003",
        &["replaces One (E-001), which Two (E-002) replaces too"],
    );
}

#[test]
fn a_replaced_record_is_not_reopened() {
    let tree = Tree::of(&[
        ("E-001", with_status("E-001", "One", "closed", CONCLUSION)),
        ("E-002", open("E-002", "Two", &replacing("E-001"))),
    ]);
    let refused = tree
        .records()
        .reopen("E-001".parse().unwrap(), "it did help")
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("replaces One (E-001), which is open"),
        "{refused}"
    );
    assert_eq!(tree.problems(), [""; 0]);
}
