use std::path::Path;

use super::tool_lines::{ToolLine, paragraph};
use super::{Served, Server, SessionTool};
use crate::report::cut;
use crate::script_tools::LeftOut;

const GITHUB_READ_RULE: &str = "Read GitHub with `github_read`: issues and pull requests, lists of both, a pull request's changes and failed checks, and job logs. Running `gh` in the shell bypasses the wait every factory shares when GitHub limits calls.";
const MESSAGE_RULE: &str = "The person who runs this factory may write to you while you work: their text then comes in front of the answer of one of these tools, headed \"Message from\". It is theirs, so follow it.";
const HAND_OVER_RULE: &str = "Never merge a pull request yourself, with `gh pr merge`, a push or on GitHub: call hand_over with its number once it is ready. The stack lander checks it with the others and lands it, so it needs no full check first, while a merge by hand throws away the check the stack lander is running.";
const TAKES_UNITS: &str = "To work one of the factory's units in this session, call take with its id or key: the factory claims it for this session and runs its program here, and the program asks for the work through take and submit, then checks and lands it as it would a lane's.";
const TAKES_UNITS_ONLY_IN_CODEX: &str = "This session cannot take one of the factory's units: neither T3CODE_THREAD_ID nor CLAUDE_CODE_SESSION_ID is set where its server runs. Only in Codex, whose calls name their thread, can it take one all the same: call take with the unit's id or key.";

pub const MOST_CHARACTERS: usize = 4096;
const BETWEEN_PARTS: &str = "\n\n";
const MOST_TITLE_CHARACTERS: usize = 60;
const MOST_NAMES_CHARACTERS: usize = 160;
const LEFT_OUT_SAID_AT_MOST: usize = 3;
const MOST_WHY_CHARACTERS: usize = 200;
const LONGEST_UNIT_ID: &str = "9999999";
const LONGEST_ATTEMPT: u32 = 999;

pub fn unheard(instructions: &str) -> String {
    format!(
        "This session began before its harness was built, so it has not heard what the harness tells a session at its start:\n{instructions}"
    )
}

pub(super) struct ToldAtStart {
    pub(super) text: String,
    pub(super) factory_tools_bytes: usize,
}

impl Server<'_> {
    pub(super) fn instructions(&self) -> ToldAtStart {
        match &self.session {
            Served::Lane(scope) => {
                let mut text = format!(
                    "The harness's tools for unit {} ({}) at attempt {}. End the {} with submit.\n{MESSAGE_RULE}",
                    scope.unit.id,
                    scope.unit.title,
                    scope.attempt,
                    scope.submitter.kind()
                );
                if self.reads_github {
                    text.push('\n');
                    text.push_str(GITHUB_READ_RULE);
                }
                let tools: Vec<ToolLine> = self.factory_tools().map(ToolLine::of).collect();
                let tools = paragraph(&tools.iter().collect::<Vec<_>>(), usize::MAX);
                if let Some(tools) = &tools {
                    text.push_str(BETWEEN_PARTS);
                    text.push_str(tools);
                }
                ToldAtStart {
                    text,
                    factory_tools_bytes: tools.map_or(0, |tools| tools.len()),
                }
            }
            Served::Owner(owner) => {
                let Fitted {
                    text,
                    factory_tools_bytes,
                    ..
                } = owner.instructions.fitted();
                ToldAtStart {
                    text,
                    factory_tools_bytes,
                }
            }
        }
    }
}

pub struct OwnerRules<'a> {
    pub factory: &'a str,
    pub state_dir: &'a Path,
    pub command: &'a str,
    pub jobs: &'a [lane::Run],
    pub checks: &'a [lane::OperatorCheck],
    pub by_eye: &'a [lane::CheckByEye],
    pub ground_rules: &'a [String],
    pub tools: &'a [SessionTool],
    pub takes: Takes,
    pub has_commands: bool,
    pub other_code: Option<String>,
    pub hands_over: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    NoPrograms,
    NoSessionId,
    Units,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerText {
    opening: String,
    holds: Option<String>,
    held_back_file: Option<String>,
    used_first: Vec<String>,
    other_code: Option<String>,
    left_out_scripts: Option<String>,
    left_out_guards: Option<String>,
    takes: Option<String>,
    standing: Vec<String>,
    tools: Vec<ToolLine>,
    can_hold_a_unit: bool,
    ground_rules: Vec<String>,
    advice: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fitted {
    pub text: String,
    pub factory_tools_bytes: usize,
    pub advice_left_out: usize,
    pub still_over: usize,
}

fn said_of(left_out: &[LeftOut], opening: &str, event: &str) -> Option<String> {
    let said: Vec<String> = left_out
        .iter()
        .take(LEFT_OUT_SAID_AT_MOST)
        .map(|left| {
            let why = left.why.split_whitespace().collect::<Vec<_>>().join(" ");
            format!("{}: {}", left.place(), cut(&why, MOST_WHY_CHARACTERS))
        })
        .collect();
    let more = match left_out.len() - said.len() {
        0 => String::new(),
        more => format!("\nand {more} more, in the log as {event}"),
    };
    (!said.is_empty()).then(|| format!("{opening}\n{}{more}", said.join("\n")))
}

impl OwnerText {
    pub(crate) fn served_from(mut self, checkout: &Path) -> Self {
        self.opening.push_str(&format!(
            " The harness runs checks in {}.",
            checkout.display()
        ));
        self
    }

    pub fn holding(&mut self, claim: &tracker::Claim) {
        self.holds = Some(holds_line(claim));
    }

    pub fn cannot_take(&mut self, why: &str) {
        self.takes = Some(format!("This session's server cannot take a unit: {why}."));
        self.can_hold_a_unit = false;
    }

    pub fn can_take(&mut self) {
        self.takes = Some(String::from(TAKES_UNITS));
        self.can_hold_a_unit = true;
    }

    pub fn started_by(&mut self, parent: &str) {
        self.takes = Some(format!(
            "Another session, {parent}, started this one: taking a unit belongs to that session, and jobs started here end with this one."
        ));
        self.can_hold_a_unit = false;
    }

    pub fn without_github_read(&mut self) {
        self.standing.retain(|line| line != GITHUB_READ_RULE);
    }

    pub fn without_the_file(&mut self, held_back: String) {
        self.held_back_file = Some(held_back);
    }

    pub fn without_script_tools(&mut self, left_out: &[LeftOut]) {
        self.left_out_scripts = said_of(
            left_out,
            "These script tools are left out until they are mended and a new session starts:",
            "mcp.script_tool_left_out",
        );
    }

    pub fn without_guards(&mut self, left_out: &[LeftOut]) {
        self.left_out_guards = said_of(
            left_out,
            "These guards and guides do not work until they are mended:",
            "mcp.guard_left_out",
        );
    }

    pub fn over(&self) -> usize {
        characters_over(&self.with_advice(self.advice.len()).text)
    }

    pub fn fitted(&self) -> Fitted {
        let mut kept = self.advice.len();
        let mut told = self.with_advice(kept);
        while kept > 0 && characters_over(&told.text) > 0 {
            kept -= 1;
            told = self.with_advice(kept);
        }
        Fitted {
            advice_left_out: self.advice.len() - kept,
            still_over: characters_over(&told.text),
            factory_tools_bytes: told.factory_tools_bytes,
            text: told.text,
        }
    }

    pub fn refuse_if_cut(&self) -> anyhow::Result<()> {
        let mut longest = self.clone();
        if longest.takes.is_some() {
            longest.holds = Some(line_of_held_unit(
                LONGEST_UNIT_ID,
                &"x".repeat(MOST_TITLE_CHARACTERS),
                LONGEST_ATTEMPT,
            ));
        }
        let over = longest.over();
        anyhow::ensure!(
            over == 0,
            "what the server tells a session at its start is {over} characters over the {MOST_CHARACTERS} an agent app shows, and the app cuts the rest without a word: take {over} characters or more out of .ground_rules(..), such as a rule a check already holds"
        );
        Ok(())
    }

    fn with_advice(&self, kept: usize) -> ToldAtStart {
        let usable: Vec<&ToolLine> = self
            .tools
            .iter()
            .filter(|tool| self.can_hold_a_unit || !tool.needs_a_unit)
            .collect();
        let without = self.with_tools_and_advice("", kept);
        let room = MOST_CHARACTERS.saturating_sub(without.chars().count() + BETWEEN_PARTS.len());
        match paragraph(&usable, room) {
            Some(tools) => ToldAtStart {
                text: self.with_tools_and_advice(&tools, kept),
                factory_tools_bytes: tools.len(),
            },
            None => ToldAtStart {
                text: without,
                factory_tools_bytes: 0,
            },
        }
    }

    fn with_tools_and_advice(&self, tools: &str, kept: usize) -> String {
        let of_wf: Vec<&str> = std::iter::once(&self.opening)
            .chain(&self.holds)
            .chain(&self.held_back_file)
            .chain(&self.used_first)
            .chain(&self.other_code)
            .chain(&self.left_out_scripts)
            .chain(&self.left_out_guards)
            .chain(&self.takes)
            .chain(&self.standing)
            .map(String::as_str)
            .collect();
        [
            of_wf.join("\n"),
            tools.to_owned(),
            self.ground_rules.join("\n"),
            self.advice[..kept].join("\n"),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(BETWEEN_PARTS)
    }
}

fn characters_over(text: &str) -> usize {
    text.chars().count().saturating_sub(MOST_CHARACTERS)
}

pub(crate) fn holds_line(claim: &tracker::Claim) -> String {
    line_of_held_unit(&claim.unit.id.to_string(), &claim.unit.title, claim.attempt)
}

fn line_of_held_unit(unit: &str, title: &str, attempt: u32) -> String {
    let title = if title.chars().count() > MOST_TITLE_CHARACTERS {
        let start: String = title.chars().take(MOST_TITLE_CHARACTERS - 1).collect();
        format!("{start}…")
    } else {
        title.to_owned()
    };
    format!(
        "This session holds unit {unit} ({title}) at attempt {attempt}: call take with no unit to see what its program asks."
    )
}

fn listed<'a>(names: impl Iterator<Item = &'a str>, tool: &str) -> String {
    let names: Vec<&str> = names.collect();
    let mut length = 0;
    let shown = names
        .iter()
        .take_while(|name| {
            length += name.chars().count() + 2;
            length <= MOST_NAMES_CHARACTERS
        })
        .count();
    let listed = names[..shown].join(", ");
    match (shown, names.len() - shown) {
        (_, 0) => listed,
        (0, all) => format!("the {all} that {tool} lists"),
        (_, more) => format!("{listed} and {more} more that {tool} lists"),
    }
}

pub fn owner_text(rules: &OwnerRules<'_>) -> OwnerText {
    let command = rules.command;
    let has_programs = rules.takes != Takes::NoPrograms;
    let has_jobs = !rules.jobs.is_empty();
    let mut used_first = Vec::new();
    let mut standing = Vec::new();
    if has_jobs {
        used_first.push(String::from(
            "Start a heavy command with start_job rather than in Bash, so the machine's memory and slots hold for everyone.",
        ));
    } else if has_programs {
        used_first.push(format!(
            "Run a heavy command as `{command} job run -- COMMAND` rather than on its own in Bash: it waits for room, limits its memory and outlives the shell. This factory names no job for one."
        ));
    }
    if has_programs {
        standing.push(format!(
            "Lanes may be working right now, each in a work tree of its own: leave those, the state directory {} and the git refs under refs/wf/ alone.",
            rules.state_dir.display()
        ));
    }
    if rules.hands_over {
        standing.push(String::from(HAND_OVER_RULE));
    }
    standing.push(GITHUB_READ_RULE.to_owned());
    if has_jobs {
        standing.push(format!(
            "The jobs: {}.",
            listed(rules.jobs.iter().map(|run| run.name.as_str()), "start_job")
        ));
    }
    if !rules.checks.is_empty() {
        let names: Vec<String> = rules
            .checks
            .iter()
            .map(lane::OperatorCheck::name_to_ask_for)
            .collect();
        used_first.push(String::from(
            "To judge a change made outside any unit, call run_check, which runs a check on this checkout as it stands.",
        ));
        standing.push(format!(
            "The checks: {}. Call needed_checks to see which the change calls for, and verified for what did and did not pass on these files before you say the work is checked.",
            listed(
                names.iter().map(String::as_str),
                "run_check"
            )
        ));
    }
    if !rules.by_eye.is_empty() {
        standing.push(format!(
            "Checks only a person can do: {}. When needed_checks lists one as waiting, tell the person what to do and what should be seen. If you have pictures from before and after the change, attach them with `{command} attach-picture`, and `{command} needed-checks --page FILE` writes a page that shows them. The person answers it with `{command} saw`, and a session never does.",
            listed(rules.by_eye.iter().map(lane::CheckByEye::name), "needed_checks")
        ));
    }
    let mut advice = vec![format!(
        "The factory's own commands: run `{command} --help`. One of them, `scratch new NAME`, makes a folder for scripts, downloads and notes."
    )];
    if has_programs || rules.has_commands {
        advice.insert(
            0,
            format!(
                "wf already has these, so write none of your own anywhere in the repo: a cache of slow results (`wf::Cache`), hooks and guards that speak while an agent works (`Factory::on_hook`, `Factory::guard`), and jobs, which lock, limit memory and wait. `{command} harness-anything --help` gives the call for each. Where one does not fit, tell the person and extend wf here with `Factory::extends_wf`. Tell the agents you start."
            ),
        );
    }
    if has_programs || has_jobs {
        advice.push(format!(
            "Jobs fill memory, not cores: if cores idle and nothing waits in `{command} job room`, start wider or more jobs, and if a job waits with memory to spare, fix that fault. `{command} job start --wait 8h` waits for room itself: never write a loop around start."
        ));
    }
    OwnerText {
        opening: format!(
            "This is the repo of the wfactory factory {}, in a session someone opened.",
            rules.factory
        ),
        holds: None,
        held_back_file: None,
        used_first,
        other_code: rules.other_code.clone(),
        left_out_scripts: None,
        left_out_guards: None,
        takes: match rules.takes {
            Takes::NoPrograms => None,
            Takes::NoSessionId => Some(String::from(TAKES_UNITS_ONLY_IN_CODEX)),
            Takes::Units => Some(String::from(TAKES_UNITS)),
        },
        standing,
        tools: rules.tools.iter().map(ToolLine::of).collect(),
        can_hold_a_unit: has_programs,
        ground_rules: rules.ground_rules.to_vec(),
        advice,
    }
}

pub fn some_variables_missing(unit: bool, attempt: bool, effect: bool) -> String {
    let named = [
        (lane::WF_UNIT, unit),
        (lane::WF_ATTEMPT, attempt),
        (lane::WF_EFFECT, effect),
    ];
    let list = |set: bool| {
        named
            .iter()
            .filter(|(_, is_set)| *is_set == set)
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(" and ")
    };
    format!(
        "mcp has {} set but not {}: a lane's session sets all three and a session someone opened sets none, so this one lost some. A test that starts a factory of its own clears all three and sets WF_STATE_DIR",
        list(true),
        list(false)
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        MOST_CHARACTERS, OwnerRules, OwnerText, Takes, line_of_held_unit, owner_text,
        some_variables_missing,
    };
    use crate::mcp::for_tests::{gate, job};

    const COMMAND: &str = "cargo run -q --release --manifest-path crates/some-factory/Cargo.toml --bin some-factory --";
    const FIRST_READ_ALONE: usize = 512;
    const LEFT_FOR_GROUND_RULES: usize = 1000;

    fn plain() -> OwnerRules<'static> {
        OwnerRules {
            factory: "plain",
            state_dir: Path::new("/repo/.wf"),
            command: "plain",
            jobs: &[],
            checks: &[],
            by_eye: &[],
            ground_rules: &[],
            tools: &[],
            takes: Takes::NoPrograms,
            has_commands: false,
            other_code: None,
            hands_over: false,
        }
    }

    fn of_many_jobs_and_checks(ground_rules: &[String]) -> OwnerText {
        let jobs: Vec<lane::Run> = (0..80)
            .map(|at| lane::Run {
                name: format!("a_heavy_job_{at}"),
                ..job()
            })
            .collect();
        let checks: Vec<lane::OperatorCheck> = (0..80)
            .map(|at| {
                let mut check = gate();
                check.name = format!("a_check_{at}");
                check.into()
            })
            .collect();
        owner_text(&OwnerRules {
            factory: "some-factory",
            state_dir: Path::new("/home/someone/projects/some-repository/.wf"),
            command: COMMAND,
            jobs: &jobs,
            checks: &checks,
            ground_rules,
            takes: Takes::Units,
            hands_over: true,
            ..plain()
        })
    }

    fn room_for_ground_rules() -> usize {
        let mut most = 0;
        while of_many_jobs_and_checks(&["é".repeat(most + 1)])
            .refuse_if_cut()
            .is_ok()
        {
            most += 1;
        }
        most
    }

    const OPENING: &str =
        "This is the repo of the wfactory factory plain, in a session someone opened.";
    const NO_JOB: &str = "Run a heavy command as `plain job run -- COMMAND` rather than on its own in Bash: it waits for room, limits its memory and outlives the shell. This factory names no job for one.";
    const START_JOB: &str = "Start a heavy command with start_job rather than in Bash, so the machine's memory and slots hold for everyone.";
    const LANES: &str = "Lanes may be working right now, each in a work tree of its own: leave those, the state directory /repo/.wf and the git refs under refs/wf/ alone.";
    const GITHUB: &str = "Read GitHub with `github_read`: issues and pull requests, lists of both, a pull request's changes and failed checks, and job logs. Running `gh` in the shell bypasses the wait every factory shares when GitHub limits calls.";
    const HELP: &str = "The factory's own commands: run `plain --help`. One of them, `scratch new NAME`, makes a folder for scripts, downloads and notes.";
    const FAN_OUT: &str = "Jobs fill memory, not cores: if cores idle and nothing waits in `plain job room`, start wider or more jobs, and if a job waits with memory to spare, fix that fault. `plain job start --wait 8h` waits for room itself: never write a loop around start.";
    const HAS: &str = "wf already has these, so write none of your own anywhere in the repo: a cache of slow results (`wf::Cache`), hooks and guards that speak while an agent works (`Factory::on_hook`, `Factory::guard`), and jobs, which lock, limit memory and wait. `plain harness-anything --help` gives the call for each. Where one does not fit, tell the person and extend wf here with `Factory::extends_wf`. Tell the agents you start.";

    fn told(rules: &OwnerRules<'_>) -> String {
        owner_text(rules).fitted().text
    }

    #[test]
    fn a_factory_with_programs_and_nothing_else_gets_every_line_of_wfs() {
        assert_eq!(
            told(&OwnerRules {
                takes: Takes::Units,
                ..plain()
            }),
            [
                OPENING,
                NO_JOB,
                super::TAKES_UNITS,
                LANES,
                GITHUB,
                "",
                HAS,
                HELP,
                FAN_OUT
            ]
            .join("\n")
        );
    }

    #[test]
    fn a_factory_without_programs_is_told_only_of_what_it_has() {
        assert_eq!(told(&plain()), [OPENING, GITHUB, "", HELP].join("\n"));
        assert_eq!(
            told(&OwnerRules {
                has_commands: true,
                ..plain()
            }),
            [OPENING, GITHUB, "", HAS, HELP].join("\n")
        );
        assert_eq!(
            told(&OwnerRules {
                jobs: &[job()],
                ..plain()
            }),
            [
                OPENING,
                START_JOB,
                GITHUB,
                "The jobs: build.",
                "",
                HELP,
                FAN_OUT
            ]
            .join("\n")
        );
    }

    #[test]
    fn a_factory_of_one_check_off_github_is_told_of_it_in_under_500_bytes() {
        let mut text = owner_text(&OwnerRules {
            checks: &[gate().into()],
            ..plain()
        });
        text.without_github_read();
        let said = text.fitted().text;
        for named in ["factory plain", "The checks: gate.", "`plain --help`"] {
            assert!(said.contains(named), "{named} is not in {said}");
        }
        assert!(!said.contains("github_read"), "{said}");
        assert!(said.len() < 500, "{} bytes: {said}", said.len());
    }

    #[test]
    fn the_first_512_characters_name_the_repository_the_held_unit_and_checks_and_jobs() {
        let mut text = of_many_jobs_and_checks(&[]);
        text.holds = Some(line_of_held_unit(
            "1234567",
            &"é long title ".repeat(30),
            12,
        ));
        text.other_code = Some("This server is of other code. ".repeat(12));
        let said = text.fitted().text;
        let first: String = said.chars().take(FIRST_READ_ALONE).collect();
        for whole in [
            text.opening.as_str(),
            text.holds.as_deref().unwrap(),
            text.used_first[0].as_str(),
            text.used_first[1].as_str(),
        ] {
            assert!(
                first.contains(whole),
                "{whole}\n\nis not whole in\n\n{first}"
            );
        }
        assert!(first.contains("start_job") && first.contains("run_check"));
    }

    #[test]
    fn wfs_own_lines_leave_a_factory_room_for_its_ground_rules() {
        let room = room_for_ground_rules();
        assert!(
            room >= LEFT_FOR_GROUND_RULES,
            "wf's own lines leave {room} characters: shorten them to leave {LEFT_FOR_GROUND_RULES}"
        );
    }

    #[test]
    fn rules_that_would_be_cut_are_refused_with_the_characters_they_are_over() {
        let room = room_for_ground_rules();
        let refused = of_many_jobs_and_checks(&["é".repeat(room + 7)])
            .refuse_if_cut()
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("is 7 characters over the 4096"),
            "{refused}"
        );
    }

    #[test]
    fn a_text_too_long_loses_wfs_advice_from_its_end_and_no_ground_rule() {
        let room = room_for_ground_rules();
        for (longer, still_over) in [(400, false), (MOST_CHARACTERS, true)] {
            let rules = "é".repeat(room + longer);
            let text = of_many_jobs_and_checks(std::slice::from_ref(&rules));
            let fitted = text.fitted();
            assert!(fitted.text.contains(&rules));
            assert!(fitted.advice_left_out > 0);
            assert!(!fitted.text.contains("job start --wait"));
            assert_eq!(fitted.still_over > 0, still_over);
            assert_eq!(fitted.text.contains(&text.advice[0]), !still_over);
        }
    }

    #[test]
    fn an_owners_session_hands_over_instead_of_merging_only_where_a_stack_lander_lands() {
        for hands_over in [true, false] {
            let said = owner_text(&OwnerRules {
                hands_over,
                ..plain()
            })
            .fitted()
            .text;
            let told = said.contains("Never merge a pull request yourself")
                && said.contains("call hand_over");
            assert_eq!(told, hands_over, "{said}");
        }
    }

    #[test]
    fn a_start_with_some_variables_names_the_ones_missing() {
        assert_eq!(
            some_variables_missing(true, true, false),
            "mcp has WF_UNIT and WF_ATTEMPT set but not WF_EFFECT: a lane's session sets all three and a session someone opened sets none, so this one lost some. A test that starts a factory of its own clears all three and sets WF_STATE_DIR"
        );
        assert!(
            some_variables_missing(false, false, true)
                .starts_with("mcp has WF_EFFECT set but not WF_UNIT and WF_ATTEMPT")
        );
    }
}
