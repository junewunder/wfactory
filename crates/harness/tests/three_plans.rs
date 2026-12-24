#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use support::{EDITED, World, answers, git, logged, succeeds};
use wf::{Value, json};

const THREE_PLANS: &str = "current+three-plans";
const OF_THE_BASE: &str = "of-the-base.txt";
const OLD: &str = "old.txt";
const LOOK_AGAIN: &str = "Reviews sent this work back";

struct Worked {
    world: World,
    unit: Value,
}

impl Worked {
    fn under(arm: &str, planner: &str, builder: &str, reviews: impl Fn(&World)) -> Worked {
        let world = World::new();
        std::fs::write(world.repo().join(OF_THE_BASE), "as it was\n").unwrap();
        git(&world.repo(), &["add", OF_THE_BASE]);
        git(&world.repo(), &["commit", "-q", "-m", "a file of the base"]);
        git(&world.repo(), &["push", "-q"]);
        world.workers_edit_by(&format!(
            r#"saw='{saw}'
if grep -q 'Plan how to resolve' "$WF_PROMPT_FILE"; then
  role=plan
  n=$(($(cat '{planners}' 2>/dev/null || echo 0) + 1))
  echo "$n" > '{planners}'
  echo "$n: $(git status --porcelain) $(ls .wf-gathered | tr '\n' ' ')$(grep -rl 'made by planner' . || true)" >> "$saw"
  report="Say hello, made by planner $n."
  {planner}
else
  {builder}
fi"#,
            saw = world.at("saw").display(),
            planners = world.at("planners").display(),
        ));
        reviews(&world);
        let payload = json!({"assignment": world.freezes_an_issue(), "arm": arm}).to_string();
        let add = ["tracker", "add", "Say hello", "--kind", "trial"];
        succeeds(world.trial(&[&add[..], &["--payload", &payload]].concat()));
        let mut worked = Worked {
            world,
            unit: Value::Null,
        };
        worked.goes_on();
        worked
    }

    fn goes_on(&mut self) {
        succeeds(self.world.trial(&["lane", "--name", "t", "--until-empty"]));
        self.unit = answers(self.world.trial(&["--json", "tracker", "show", "1"]));
    }

    fn goes_back(&mut self) {
        succeeds(
            self.world
                .trial(&["tracker", "requeue", "1", "--note", "again"]),
        );
        self.goes_on();
    }

    fn roles(&self) -> Vec<String> {
        self.world
            .prompts()
            .into_iter()
            .map(|(role, _)| role)
            .collect()
    }

    fn asked(&self, wanted: &str) -> Vec<String> {
        self.world
            .prompts()
            .into_iter()
            .filter(|(role, _)| role == wanted)
            .map(|(_, prompt)| prompt)
            .collect()
    }

    fn handed_in(&self) -> String {
        let transitions = self.unit.to_string();
        let commit = transitions
            .split_once("handed in ")
            .unwrap_or_else(|| panic!("nothing handed in: {transitions}"))
            .1;
        commit[..40].to_owned()
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        logged(&self.world.at("state"), name)
    }
}

fn is_refused_twice(world: &World) {
    world.next_review_finds("say it louder");
    world.once_a_review_finds_something(&format!(
        "if [ ! -f '{again}' ]; then touch '{again}'; echo 'still too quiet' > '{findings}'; fi",
        again = world.at("again").display(),
        findings = world.at("findings").display(),
    ));
}

fn files_at(repo: &Path, commit: &str) -> String {
    git(repo, &["ls-tree", "-r", "--name-only", commit])
}

#[test]
fn three_agents_plan_from_the_same_inputs_and_the_builder_is_handed_all_three() {
    let worked = Worked::under(
        THREE_PLANS,
        "echo mine > left-by-a-planner.txt",
        &format!(
            r#"awk 1 .wf-gathered/plan-*.md >> "$saw"
echo hello >> {EDITED}
report='Built from plan 2. It is short.'"#
        ),
        |_| {},
    );
    assert_eq!(worked.roles(), ["plan", "plan", "plan", "work", "review"]);
    let planners = worked.asked("plan");
    assert_eq!(planners[0], planners[1]);
    assert_eq!(planners[0], planners[2]);
    assert!(planners[0].contains("assignment.json") || planners[0].contains("issue.json"));

    let saw = worked.world.saw();
    let inputs: Vec<&str> = saw[..3]
        .iter()
        .map(|line| line.split_once(": ").unwrap().1)
        .collect();
    assert_eq!(inputs, [inputs[0]; 3], "one planner left another something");
    assert!(!inputs[0].contains("plan-"), "{inputs:?}");
    assert_eq!(
        saw[3..],
        [1, 2, 3].map(|n| format!("Say hello, made by planner {n}."))
    );
    let builder = &worked.asked("work")[0];
    for planner in 1..=3 {
        let file = format!("`.wf-gathered/plan-{planner}.md`");
        assert!(builder.contains(&file), "{builder}");
    }
    assert!(!builder.contains(LOOK_AGAIN), "{builder}");

    assert_eq!(
        files_at(&worked.world.repo(), &worked.handed_in()),
        format!("{EDITED}\n{OF_THE_BASE}"),
        "Undo what a planner changed"
    );
    assert_eq!(worked.logged("planner.changes_undone").len(), 3);
    let (plans, builds): (Vec<Value>, Vec<Value>) = worked
        .logged("arm.given")
        .into_iter()
        .partition(|given| given["task"] == "plan");
    assert_eq!(plans.len(), 3);
    for runs in ["checks", "jobs", "proves"] {
        assert!(plans.iter().all(|plan| plan[runs] == ""), "{plans:?}");
        assert!(builds.iter().all(|build| build[runs] != ""), "{builds:?}");
    }
    assert!(!builds.is_empty());
}

#[test]
fn a_planner_that_dies_leaves_the_builder_two_plans() {
    let worked = Worked::under(
        THREE_PLANS,
        r#"if [ "$n" = 2 ]; then exit 1; fi"#,
        &format!("awk 1 .wf-gathered/plan-*.md >> \"$saw\"; echo hello >> {EDITED}"),
        |_| {},
    );
    assert_eq!(worked.roles(), ["plan", "plan", "work", "review"]);
    assert_eq!(
        worked.world.saw()[3..],
        [1, 3].map(|n| format!("Say hello, made by planner {n}."))
    );
    let builder = &worked.asked("work")[0];
    assert!(!builder.contains("plan-2.md"), "{builder}");
    worked.handed_in();
    let made = worked.logged("plans.made");
    assert_eq!(made[0]["plans"], 2);
    assert!(made[0]["died"].as_str().unwrap().contains("planner 2"));
}

#[test]
fn nothing_is_built_when_every_planner_dies() {
    let worked = Worked::under(THREE_PLANS, "exit 1", "true", |_| {});
    assert_eq!(worked.roles(), [""; 0]);
    let unit = worked.unit.to_string();
    assert!(unit.contains("no planner handed in a plan"), "{unit}");
}

#[test]
fn no_planner_starts_under_an_arm_that_asks_for_none() {
    let worked = Worked::under(
        "current",
        "true",
        &format!("echo hello >> {EDITED}"),
        is_refused_twice,
    );
    assert_eq!(
        worked.roles(),
        ["work", "review", "work", "review", "work", "review"]
    );
    for prompt in worked.asked("work") {
        assert!(!prompt.contains("plan-1.md"), "{prompt}");
        assert!(!prompt.contains(LOOK_AGAIN), "{prompt}");
    }
    assert_eq!(worked.logged("plans.made").len(), 0);
}

#[test]
fn a_second_refusal_shows_the_plans_not_built_and_starting_over_leaves_nothing_old() {
    let worked = Worked::under(
        THREE_PLANS,
        "true",
        &format!(
            r#"back=$(sed -n 's/.*`\(git restore --source=.* --staged --worktree :\/\)`.*/\1/p' "$WF_PROMPT_FILE")
  if [ -n "$back" ]; then
    eval "$back"
    git diff --quiet origin/main -- && echo 'as the base' >> "$saw"
    ls >> "$saw"
    echo hello > {EDITED}
    report='Built from plan 3. The findings are about what plan 2 does.'
  else
    echo old >> {OLD}
    echo changed >> {OF_THE_BASE}
    echo loud >> {EDITED}
    report='Built from plan 2. It is short.'
  fi"#
        ),
        is_refused_twice,
    );
    let builders = worked.asked("work");
    assert_eq!(builders.len(), 3);
    for prompt in &builders[..2] {
        assert!(!prompt.contains(LOOK_AGAIN), "{prompt}");
    }
    let shown = builders[2]
        .lines()
        .find(|line| line.starts_with(LOOK_AGAIN))
        .unwrap();
    for part in ["back 2 times", "plan-1.md", "plan-3.md"] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    assert!(!shown.contains("plan-2.md"), "{shown}");
    assert!(builders[2].contains("still too quiet"), "{}", builders[2]);

    assert_eq!(worked.world.saw()[3..], ["as the base", OF_THE_BASE]);
    let repo = worked.world.repo();
    let commit = worked.handed_in();
    assert_eq!(files_at(&repo, &commit), format!("{EDITED}\n{OF_THE_BASE}"));
    let holds = |file: &str| git(&repo, &["show", &format!("{commit}:{file}")]);
    assert_eq!([holds(EDITED), holds(OF_THE_BASE)], ["hello", "as it was"]);
}

#[test]
fn a_later_attempt_goes_on_with_the_same_plans_until_the_issue_reads_differently() {
    let mut worked = Worked::under(
        THREE_PLANS,
        "true",
        &format!(
            r#"echo hello >> {EDITED}
  report='Built from plan 1. It is short.'
  if [ "$(basename "$PWD")" != unit-1-a1 ] || grep -q '{LOOK_AGAIN}' "$WF_PROMPT_FILE"; then outcome=cant; fi"#
        ),
        is_refused_twice,
    );
    assert_eq!(worked.asked("plan").len(), 3);
    assert_eq!(worked.asked("work").len(), 3);

    worked.goes_back();
    assert_eq!(worked.asked("plan").len(), 3, "the plans were made again");
    let again = &worked.asked("work")[3];
    for part in ["back 2 times", "not built from: `.wf-gathered/plan-2.md`"] {
        assert!(again.contains(part), "{part}: {again}");
    }

    let mut issue = support::issue();
    issue["body"] = json!("Greet the reader by name.");
    std::fs::write(worked.world.at("frozen.json"), issue.to_string()).unwrap();
    worked.goes_back();
    assert_eq!(worked.asked("plan").len(), 6);
    let anew = &worked.asked("work")[4];
    assert!(!anew.contains(LOOK_AGAIN), "{anew}");
}
