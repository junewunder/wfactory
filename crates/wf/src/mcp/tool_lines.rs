use super::SessionTool;
use crate::describe::first_sentence;

pub(super) const MOST_BYTES: usize = 1500;
const HEADING: &str = "The factory's own tools:";
const SHORTEST_CUT: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ToolLine {
    name: String,
    says: String,
    pub(super) needs_a_unit: bool,
}

impl ToolLine {
    pub(super) fn of(tool: &SessionTool) -> ToolLine {
        ToolLine {
            name: tool.name.clone(),
            says: first_sentence(&tool.description),
            needs_a_unit: tool.call.needs_a_unit(),
        }
    }

    fn cut_to(&self, most: usize) -> String {
        let ToolLine { name, says, .. } = self;
        if says.chars().count() <= most {
            return format!("{name}: {says}");
        }
        let start: String = says.chars().take(most - 1).collect();
        format!("{name}: {}…", start.trim_end())
    }
}

pub(super) fn paragraph(tools: &[&ToolLine], room: usize) -> Option<String> {
    let longest = tools.iter().map(|tool| tool.says.chars().count()).max()?;
    let bound = room.min(MOST_BYTES);
    let cut_to = |most: usize| {
        let lines: Vec<String> = tools.iter().map(|tool| tool.cut_to(most)).collect();
        format!("{HEADING}\n{}", lines.join("\n"))
    };
    let most = longest.clamp(SHORTEST_CUT, MOST_BYTES);
    let with_sentences = (SHORTEST_CUT..=most)
        .rev()
        .map(cut_to)
        .find(|text| text.len() <= bound);
    Some(with_sentences.unwrap_or_else(|| names_alone(tools)))
}

fn names_alone(tools: &[&ToolLine]) -> String {
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    let all = format!("{HEADING} {}.", names.join(", "));
    if all.len() <= MOST_BYTES {
        return all;
    }
    (1..names.len())
        .rev()
        .map(|shown| {
            format!(
                "{HEADING} {} and {} more.",
                names[..shown].join(", "),
                names.len() - shown
            )
        })
        .find(|text| text.len() <= MOST_BYTES)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use lane::Submitter;
    use serde_json::{Value, json};

    use super::super::factory_tool::MAX_TOOL_NAME;
    use super::super::for_tests::{lane_session, owner_session, serving};
    use super::super::instructions::MOST_CHARACTERS;
    use super::super::made_up::asked;
    use super::super::{OwnerRules, OwnerText, Served, SessionTool, Takes, ToolFn, owner_text};
    use super::{MOST_BYTES, ToolLine, paragraph};

    const TWO: &str =
        "The factory's own tools:\nlocks: Reads e.g. a lock file.\nfolds: Folds a map.";

    fn tool(name: &str, description: &str, call: ToolFn) -> SessionTool {
        SessionTool {
            name: name.to_owned(),
            description: description.to_owned(),
            input_schema: json!({"type": "object"}),
            call,
        }
    }

    fn anywhere(name: &str, description: &str) -> SessionTool {
        tool(
            name,
            description,
            ToolFn::Anywhere(|_, _| Ok(String::new())),
        )
    }

    fn two() -> [SessionTool; 2] {
        [
            anywhere("locks", "Reads e.g. a lock file. Use it for versions."),
            anywhere("folds", "Folds a map. Use it for maps."),
        ]
    }

    fn said_of(tools: &[SessionTool], room: usize) -> String {
        let lines: Vec<ToolLine> = tools.iter().map(ToolLine::of).collect();
        paragraph(&lines.iter().collect::<Vec<_>>(), room).unwrap()
    }

    fn rules<'a>(tools: &'a [SessionTool], ground_rules: &'a [String]) -> OwnerRules<'a> {
        OwnerRules {
            factory: "plain",
            state_dir: std::path::Path::new("/repo/.wf"),
            command: "plain",
            jobs: &[],
            checks: &[],
            by_eye: &[],
            ground_rules,
            tools,
            takes: Takes::Units,
            has_commands: false,
            other_code: None,
            hands_over: false,
        }
    }

    fn told_at_the_start(session: Served, tools: &[SessionTool]) -> String {
        let state = tempfile::tempdir().unwrap();
        let os = test_services::Scripted::new();
        let mut server = serving(session, state.path(), &os);
        server.tools = tools;
        asked(&mut server, "initialize", Value::Null)["result"]["instructions"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn each_tool_has_a_line_with_its_name_and_first_sentence() {
        assert_eq!(said_of(&two(), MOST_BYTES), TWO);
    }

    #[test]
    fn sentences_too_long_together_are_cut_to_one_length_and_a_short_one_stays_whole() {
        let mut tools: Vec<SessionTool> = (0..10)
            .map(|at| anywhere(&format!("tool_{at}"), &"é".repeat(300 + at)))
            .collect();
        tools.push(anywhere("last", "Folds a map."));
        let said = said_of(&tools, MOST_BYTES);
        assert!(said.len() <= MOST_BYTES && said.len() > MOST_BYTES - 40);
        assert!(said.ends_with("\nlast: Folds a map."), "{said}");
        let lengths: Vec<usize> = said
            .lines()
            .filter(|line| line.ends_with('…'))
            .map(|line| line.chars().count())
            .collect();
        assert_eq!(lengths, [lengths[0]; 10], "{said}");
    }

    #[test]
    fn sixty_tools_are_all_named_within_the_bound() {
        let tools: Vec<SessionTool> = (0..60)
            .map(|at| anywhere(&format!("made_up_tool_{at:02}"), &"Folds a map ".repeat(20)))
            .collect();
        let said = said_of(&tools, MOST_BYTES);
        assert!(said.len() <= MOST_BYTES, "{}", said.len());
        for tool in &tools {
            assert!(said.contains(&tool.name), "{} is not in {said}", tool.name);
        }
    }

    #[test]
    fn names_that_pass_the_bound_by_themselves_end_with_how_many_more_there_are() {
        let tools: Vec<SessionTool> = (0..60)
            .map(|at| anywhere(&format!("{at:0MAX_TOOL_NAME$}"), "Folds."))
            .collect();
        let said = said_of(&tools, MOST_BYTES);
        assert!(said.len() <= MOST_BYTES);
        let named = said.matches(", ").count() + 1;
        assert!(
            said.ends_with(&format!(" and {} more.", 60 - named)),
            "{said}"
        );
    }

    #[test]
    fn a_lanes_session_is_told_of_the_tools_it_can_use_and_of_nothing_when_there_are_none() {
        let mut tools = two().to_vec();
        tools.push(tool(
            "work",
            "Works.",
            ToolFn::OnWork(|_, _| Ok(String::new())),
        ));
        tools.push(tool(
            "opened",
            "Opens.",
            ToolFn::InOpenedSessions(|_, _| Ok(String::new())),
        ));
        for (submitter, paragraph) in [
            (Submitter::Session, format!("{TWO}\nwork: Works.")),
            (Submitter::Review, TWO.to_owned()),
        ] {
            let without = told_at_the_start(lane_session(submitter, Vec::new()), &[]);
            assert!(without.ends_with("when GitHub limits calls."), "{without}");
            assert_eq!(
                told_at_the_start(lane_session(submitter, Vec::new()), &tools),
                format!("{without}\n\n{paragraph}")
            );
        }
    }

    #[test]
    fn an_opened_session_is_told_of_its_tools_before_the_ground_rules() {
        let ground_rules = [String::from("Fold by hand.")];
        let tools = two();
        let without = owner_text(&rules(&[], &ground_rules)).fitted();
        let with = owner_text(&rules(&tools, &ground_rules)).fitted();
        assert_eq!(without.factory_tools_bytes, 0);
        assert_eq!(with.factory_tools_bytes, TWO.len());
        assert_eq!(
            with.text,
            without
                .text
                .replace("\n\nFold by hand.", &format!("\n\n{TWO}\n\nFold by hand."))
        );
    }

    #[test]
    fn an_opened_session_that_can_hold_no_unit_is_not_told_of_tools_that_need_one() {
        let tools = [tool(
            "work",
            "Works.",
            ToolFn::OnUnit(|_, _| Ok(String::new())),
        )];
        let told = |text: &OwnerText| text.fitted().text.contains("work: Works.");
        let mut text = owner_text(&rules(&tools, &[]));
        assert!(told(&text));
        text.started_by("another");
        assert!(!told(&text));
        text.can_take();
        assert!(told(&text));
        text.cannot_take("no program");
        assert!(!told(&text));
        assert!(!told(&owner_text(&OwnerRules {
            takes: Takes::NoPrograms,
            ..rules(&tools, &[])
        })));
    }

    #[test]
    fn sentences_give_way_to_ground_rules_and_wfs_advice_before_an_install_is_refused() {
        let tools: Vec<SessionTool> = (0..10)
            .map(|at| anywhere(&format!("tool_{at}"), &"Folds a map ".repeat(20)))
            .collect();
        let empty = owner_text(&rules(&[], &[])).fitted().text.chars().count();
        let ground_rules = ["é".repeat(MOST_CHARACTERS - empty - 700)];
        let text = owner_text(&rules(&tools, &ground_rules));
        text.refuse_if_cut().unwrap();
        let fitted = text.fitted();
        assert_eq!((fitted.advice_left_out, fitted.still_over), (0, 0));
        assert!(fitted.factory_tools_bytes < 700);
        assert!(fitted.text.contains("tool_9"));
    }

    #[test]
    fn tools_offered_logs_the_bytes_the_paragraph_took() {
        let tools = two();
        for (tools, bytes) in [(&tools[..], TWO.len()), (&[][..], 0)] {
            for session in [
                lane_session(Submitter::Session, Vec::new()),
                match owner_session(true) {
                    Served::Owner(mut owner) => {
                        owner.instructions = owner_text(&rules(tools, &[]));
                        Served::Owner(owner)
                    }
                    lane => lane,
                },
            ] {
                let state = tempfile::tempdir().unwrap();
                let os = test_services::Scripted::new();
                let mut server = serving(session, state.path(), &os);
                server.tools = tools;
                let log = state.path().join("log.db");
                let (layer, guard) =
                    logdb::open(&log, String::from("test"), |error| panic!("{error}")).unwrap();
                test_log::captured_by(layer, || {
                    asked(&mut server, "tools/list", Value::Null);
                });
                drop(guard);
                let offered = logdb::Reader::open(&log, None)
                    .unwrap()
                    .events(&logdb::Filter {
                        name: Some(String::from("tools.offered")),
                        limit: 10,
                        ..logdb::Filter::default()
                    })
                    .unwrap();
                assert_eq!(offered[0].fields["factory_tools_bytes"], bytes);
            }
        }
    }
}
