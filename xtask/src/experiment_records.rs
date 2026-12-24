use std::path::Path;

pub fn check(root: &Path) -> anyhow::Result<()> {
    experiments::Adoptions::of_checkout(root).all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::check;
    use crate::CouldNotStart;

    #[test]
    fn the_experiment_step_passes_without_records_and_reports_every_problem_at_once() {
        let root = tempfile::tempdir().unwrap();
        check(root.path()).unwrap();
        let directory = root.path().join(experiments::DIRECTORY);
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join("E-001.toml"), "id = ").unwrap();
        std::fs::write(
            directory.join("E-003.toml"),
            "id = \"E-004\"\nname = \"Made-up\"\nstatus = \"open\"\ngoal = \"#12\"\nquestion = \"Does it help?\"\n",
        )
        .unwrap();
        let error = check(root.path()).unwrap_err();
        assert!(!error.is::<CouldNotStart>(), "{error}");
        let refused = error.to_string();
        for part in [
            "E-001.toml is not an experiment record",
            "E-002.toml is missing",
            "E-003.toml says its id is E-004",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }

    #[test]
    fn the_experiment_step_names_the_arm_whose_verdicts_do_not_add_up() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join(experiments::DIRECTORY);
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("E-001.toml");
        let closed = r##"id = "E-001"
name = "Made-up"
status = "closed"
goal = "#12"
question = "Does it help?"
outcome = "inconclusive"
learned = ["results varied"]
uncertain = "why"
next = "repeat"
sessions_used = 13

[usage]
trials = 10
trials_without_usage = 10

[[trial_counts]]
arm = "plain"
trials = 4
passes = 4
fails = 0
no_verdict = 0
sessions = 5

[[trial_counts]]
arm = "reminded"
trials = 6
passes = 3
fails = 2
no_verdict = 1
sessions = 8
"##;
        std::fs::write(&path, closed).unwrap();
        check(root.path()).unwrap();
        std::fs::write(&path, closed.replace("trials = 6", "trials = 5")).unwrap();
        let refused = check(root.path()).unwrap_err().to_string();
        for part in [
            "E-001.toml",
            "reminded",
            "add up",
            "5 trials",
            "Correct trials",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }

    #[test]
    fn the_experiment_step_refuses_a_hand_edit_to_a_running_design() {
        let root = tempfile::tempdir().unwrap();
        let records = experiments::Records::of_checkout(root.path());
        let id = records
            .create(&experiments::New {
                name: String::from("Made-up"),
                question: String::from("Does it help?"),
                goal: "#12".parse().unwrap(),
                parent: None,
                targets: None,
            })
            .unwrap()
            .id();
        let design = experiments::Design {
            baseline: Some(String::from("no reminder")),
            change: Some(String::from("one sentence")),
            session_budget: Some(12),
            stop_rule: Some(String::from("after two failures")),
            ..experiments::Design::default()
        };
        records.start(id, design).unwrap();
        check(root.path()).unwrap();
        let text = std::fs::read_to_string(records.path(id)).unwrap();
        let raised = text.replace("session_budget = 12", "session_budget = 99");
        assert_ne!(raised, text);
        std::fs::write(records.path(id), raised).unwrap();
        let refused = check(root.path()).unwrap_err().to_string();
        for part in ["Made-up (E-001)", "Reopen it", "replaces it"] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }

    fn creates_experiment(
        root: &Path,
        name: &str,
        parent: Option<experiments::Parent>,
    ) -> experiments::Id {
        experiments::Records::of_checkout(root)
            .create(&experiments::New {
                name: String::from(name),
                question: String::from("Does it help?"),
                goal: "#12".parse().unwrap(),
                parent,
                targets: None,
            })
            .unwrap()
            .id()
    }

    fn closes_experiment(root: &Path, id: experiments::Id, outcome: &str) {
        let closing = experiments::Closing {
            outcome: String::from(outcome),
            learned: vec![String::from("it was read")],
            uncertain: String::from("nothing"),
            next: String::from("nothing"),
        };
        experiments::Records::of_checkout(root)
            .close(id, &closing, &[])
            .unwrap();
    }

    fn adopts_from_a_supported_experiment(root: &Path) -> experiments::Id {
        std::fs::write(root.join("made-up.md"), "Ask whose choice it is.").unwrap();
        let id = creates_experiment(root, "Made-up", None);
        closes_experiment(root, id, "supported");
        experiments::Adoptions::of_checkout(root)
            .adopt(&experiments::NewAdoption {
                title: String::from("Made-up reminder"),
                scope: vec![experiments::Scope {
                    path: String::from("made-up.md"),
                    text: Some(String::from("whose choice")),
                }],
                replaces: String::from("nothing"),
                evidence: vec![id],
                reopen_when: String::from("a made-up model needs no reminder"),
                issue: None,
                rewords: Vec::new(),
                default_arm: None,
            })
            .unwrap();
        id
    }

    #[test]
    fn the_experiment_step_refuses_an_adoption_whose_text_has_left_its_file() {
        let root = tempfile::tempdir().unwrap();
        adopts_from_a_supported_experiment(root.path());
        check(root.path()).unwrap();
        std::fs::write(root.path().join("made-up.md"), "Ask.").unwrap();
        let refused = check(root.path()).unwrap_err().to_string();
        for part in ["A-001.toml", "made-up.md does not contain", "whose choice"] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }

    #[test]
    fn the_experiment_step_passes_while_an_adoption_is_due_for_review() {
        use experiments::Relation::{Contradicts, Replaces};
        for (relation, outcome, is_due) in [
            (Some(Contradicts), None, false),
            (Some(Contradicts), Some("inconclusive"), false),
            (Some(Contradicts), Some("supported"), true),
            (Some(Replaces), None, true),
            (None, None, true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let id = adopts_from_a_supported_experiment(root.path());
            if let Some(relation) = relation {
                let parent = Some(experiments::Parent { id, relation });
                let second = creates_experiment(root.path(), "Made-up second", parent);
                if let Some(outcome) = outcome {
                    closes_experiment(root.path(), second, outcome);
                }
            } else {
                experiments::Records::of_checkout(root.path())
                    .reopen(id, "it wore off")
                    .unwrap();
            }
            check(root.path()).unwrap();
            let adopted = experiments::Adoptions::of_checkout(root.path())
                .all()
                .unwrap();
            assert_eq!(adopted[0].is_due(), is_due, "{relation:?} {outcome:?}");
        }
    }

    #[test]
    fn the_experiment_step_refuses_a_retirement_until_what_it_retires_is_deleted() {
        let root = tempfile::tempdir().unwrap();
        let tool = root.path().join("made-up.sh");
        let retirements = root.path().join(experiments::RETIREMENTS_DIRECTORY);
        std::fs::write(&tool, "made up").unwrap();
        std::fs::create_dir_all(&retirements).unwrap();
        std::fs::write(
            retirements.join("R-001.toml"),
            "id = \"R-001\"\ntitle = \"Made-up tool\"\nobserved = \"nobody ran it\"\nreturn_when = \"it is missed\"\n[retires]\npath = \"made-up.sh\"\n",
        )
        .unwrap();
        let refused = check(root.path()).unwrap_err().to_string();
        for part in [
            "Made-up tool (R-001) retires made-up.sh",
            "delete it, or drop the retirement",
            "R-001.toml",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        std::fs::remove_file(&tool).unwrap();
        check(root.path()).unwrap();
    }

    #[test]
    fn the_experiment_step_refuses_to_retire_the_old_path_while_one_route_of_three_needs_it() {
        let root = tempfile::tempdir().unwrap();
        let records = experiments::Records::of_checkout(root.path());
        let id = records
            .create(&experiments::New {
                name: String::from("Made-up count"),
                question: String::from("Do both count alike?"),
                goal: "#12".parse().unwrap(),
                parent: None,
                targets: None,
            })
            .unwrap()
            .id();
        let closing = experiments::Closing {
            outcome: String::from("supported"),
            learned: vec![String::from("they do")],
            uncertain: String::from("nothing"),
            next: String::from("nothing"),
        };
        records.close(id, &closing, &[]).unwrap();
        let writes = |directory: &str, name: &str, text: &str| {
            let directory = root.path().join(directory);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join(name), text).unwrap();
        };
        let new = |route: &str| {
            format!(
                "[[route]]\nname = \"{route}\"\nauthoritative = \"new\"\nevidence = [\"E-001\"]\n"
            )
        };
        let old = "[[route]]\nname = \"empty-file\"\nauthoritative = \"old\"\nadvance_when = \"it is counted\"\n";
        let migrates = |last: &str| {
            let text = format!(
                "title = \"Made-up line counter\"\nold = {{ name = \"count-v1\", path = \"v1\" }}\nnew = {{ name = \"count-v2\", path = \"v2\" }}\n{}{}{last}",
                new("ascii"),
                new("crlf")
            );
            writes(experiments::MIGRATIONS_DIRECTORY, "count.toml", &text);
        };
        migrates(old);
        check(root.path()).unwrap();
        writes(
            experiments::RETIREMENTS_DIRECTORY,
            "R-001.toml",
            "id = \"R-001\"\ntitle = \"Made-up removal\"\nobserved = \"nobody ran it\"\nreturn_when = \"it is missed\"\n[retires]\npath = \"v1\"\n",
        );
        let refused = check(root.path()).unwrap_err().to_string();
        for part in [
            "Made-up removal (R-001) retires v1",
            "Made-up line counter (count)",
            "for the route empty-file:",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
        migrates(&new("empty-file"));
        check(root.path()).unwrap();
    }

    #[test]
    fn the_experiment_step_refuses_a_route_moved_without_evidence_and_two_of_one_name() {
        let root = tempfile::tempdir().unwrap();
        let migrations = root.path().join(experiments::MIGRATIONS_DIRECTORY);
        std::fs::create_dir_all(&migrations).unwrap();
        let writes = |routes: &str| {
            let text = format!(
                "title = \"Made-up line counter\"\nold = {{ name = \"count-v1\", path = \"v1\" }}\nnew = {{ name = \"count-v2\", path = \"v2\" }}\n{routes}"
            );
            std::fs::write(migrations.join("count.toml"), text).unwrap();
        };
        let on_old = "[[route]]\nname = \"ascii\"\nauthoritative = \"old\"\nadvance_when = \"it is counted\"\n";
        writes(on_old);
        check(root.path()).unwrap();
        writes(&format!(
            "{on_old}{on_old}[[route]]\nname = \"crlf\"\nauthoritative = \"new\"\n"
        ));
        let refused = check(root.path()).unwrap_err().to_string();
        for part in [
            "count.toml lists the route ascii twice",
            "the route crlf on the new side without evidence",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }
}
