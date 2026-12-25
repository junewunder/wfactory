use serde::Serialize;
use wf::anyhow::{self, Result};
use wf::clap::{self, ArgMatches, Args, Command, FromArgMatches, Subcommand};
use wf::{Ask, ClaudeCode, Effort, Factory, Gathered, Hand, Run, SignedDuration, UnitId, json};

use crate::arm::change::{all_but_models, listed};
use crate::arm::differences::Differences;
use crate::arm::{Arm, Built, CURRENT, Catalog, Session, THEN, Task, bases, how_to_name, named};
use crate::guide::{HeldOut, Moment, OWN_CUE};
use crate::issue_work::ASSIGNMENT;
use crate::second_arm::compare::{self, Compare};
use crate::three_plans::Plans;
use crate::worker;

const PLACEHOLDER_REPO: &str = "OWNER/REPO";
const PLACEHOLDER_NUMBER: u64 = 1;

#[derive(Subcommand)]
enum ArmCommand {
    #[command(
        about = "List the standing arms with their fingerprints",
        after_help = "Use it to see which arms a trial or a unit can start from, or to compare a logged fingerprint with this build's. They are for the effort named in code: a session at another effort, set with settings set or up, has another fingerprint, and arm show --fingerprint finds it. arm show says what one gives."
    )]
    List,
    Show(Show),
    Compare(Compare),
}

#[derive(Args)]
#[command(
    about = "Show what an arm gives a session and how it differs from current",
    after_help = format!("Use it before you approve a trial, to see what its arm changes. Use --fingerprint when the log or a trial's record holds a fingerprint and you want the arm behind it.\n\nIt starts nothing and logs no session. The prompt is the one a first attempt gets, with wf's own part at its end, for a made-up issue: a guide behind a cue is shown as if that issue called for it, one given at its own cue is only listed, since its text is the checkout's, and the issue's size is given as 0 bytes. A size beside a check, a job or the first inputs is what it adds to that prompt. The descriptions of wf's tools are not counted: tools.offered in the log has their size.\n\nWhere {} is set, a session of an arm that names no worker can go to Codex instead.", crate::providers::MODEL)
)]
struct Show {
    #[arg(
        required_unless_present = "fingerprint",
        help = format!("The arm to show: {}", how_to_name())
    )]
    name: Option<String>,
    #[arg(
        long,
        value_name = "HEX",
        conflicts_with = "name",
        help = "Show the arm with this fingerprint, looked for among the standing arms and each of them with one change, at each effort settings set can give. A change of model is not tried"
    )]
    fingerprint: Option<String>,
}

pub fn register(factory: Factory) -> Factory {
    factory.command(
        ArmCommand::augment_subcommands(
            Command::new("arm").about("Show the arms this factory's sessions can run under"),
        )
        .subcommand_required(true)
        .arg_required_else_help(true),
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> Result<()> {
    match ArmCommand::from_arg_matches(matches)? {
        ArmCommand::List => {
            let standing = standing(&worker::claude());
            hand.show(&lines(&standing), &json!(standing))
        }
        ArmCommand::Show(show) => {
            let (arm, default_worker) = show.arm()?;
            let shown = Shown::of(&arm, default_worker)?;
            hand.show(&shown.human(), &json!(shown))
        }
        ArmCommand::Compare(asked) => compare::run(asked, hand),
    }
}

impl Show {
    fn arm(self) -> Result<(Arm, ClaudeCode)> {
        match self.fingerprint {
            Some(fingerprint) => with_fingerprint(&fingerprint, &worker::claude()),
            None => named(self.name)
                .map(|arm| (arm, worker::claude()))
                .map_err(|unknown| anyhow::anyhow!("{unknown}")),
        }
    }
}

#[derive(Serialize)]
struct Standing {
    name: String,
    fingerprint: String,
}

fn standing(default_worker: &ClaudeCode) -> Vec<Standing> {
    bases()
        .into_iter()
        .map(|arm| Standing {
            fingerprint: arm.fingerprint(default_worker),
            name: arm.name,
        })
        .collect()
}

fn lines(standing: &[Standing]) -> String {
    standing
        .iter()
        .map(|arm| format!("{}  {}", arm.name, arm.fingerprint))
        .collect::<Vec<_>>()
        .join("\n")
}

fn with_one_change(base: &Arm) -> impl Iterator<Item = Arm> {
    all_but_models(base)
        .into_iter()
        .filter_map(|change| named(Some(format!("{}{THEN}{change}", base.name))).ok())
}

fn at_each_effort(default_worker: &ClaudeCode) -> impl Iterator<Item = ClaudeCode> {
    let as_set = Effort::ALL
        .into_iter()
        .filter(|effort| default_worker.effort != Some(*effort))
        .map(|effort| default_worker.clone().effort(effort));
    std::iter::once(default_worker.clone()).chain(as_set)
}

fn with_fingerprint(fingerprint: &str, default_worker: &ClaudeCode) -> Result<(Arm, ClaudeCode)> {
    let arms: Vec<Arm> = bases()
        .into_iter()
        .flat_map(|base| {
            let changed: Vec<Arm> = with_one_change(&base).collect();
            std::iter::once(base).chain(changed)
        })
        .collect();
    at_each_effort(default_worker)
        .find_map(|worker| {
            let arm = arms
                .iter()
                .find(|arm| arm.fingerprint(&worker).eq_ignore_ascii_case(fingerprint))?;
            Some((arm.clone(), worker))
        })
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no standing arm of this build has the fingerprint {fingerprint:?}, and none has it with one change, at any effort. The standing arms:\n{}\nAn arm of another build has another fingerprint once anything it gives has changed. So has one whose sessions ran on another worker than Claude at an effort set for it, and one with another model, which arm show finds only by its name, such as {CURRENT}{THEN}model-MODEL",
                lines(&standing(default_worker)),
            )
        })
}

#[derive(Serialize)]
struct Shown {
    name: String,
    fingerprint: String,
    worker: ShownWorker,
    time_limit: SignedDuration,
    rules_bytes: usize,
    rules: Vec<ShownRule>,
    checks_bytes: usize,
    checks: Vec<ShownRun>,
    jobs_bytes: usize,
    jobs: Vec<ShownRun>,
    proves_bytes: usize,
    proves: Vec<ShownRun>,
    first_inputs_bytes: usize,
    first_inputs: ShownInputs,
    guides: Vec<ShownGuide>,
    other_guides: Moment,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_tool_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    planners: Option<ShownPlanners>,
    asks_once_for: Vec<String>,
    differences_from_current: Differences,
    prompt_bytes: usize,
    sent_prompt_bytes: usize,
    sent_prompt: String,
}

#[derive(Serialize)]
struct ShownWorker {
    name: String,
    model: String,
    effort: Option<Effort>,
    hidden_tool: Option<&'static str>,
}

#[derive(Serialize)]
struct ShownRule {
    id: &'static str,
    sentence: &'static str,
    bytes: usize,
}

#[derive(Serialize)]
struct ShownRun {
    name: String,
    command: String,
    time_limit: SignedDuration,
    bytes: usize,
}

#[derive(Serialize)]
struct ShownPlanners {
    count: u32,
    time_limit: SignedDuration,
    sent_prompt: String,
}

#[derive(Serialize)]
struct ShownInputs {
    work: Vec<&'static str>,
    fix: Vec<&'static str>,
}

#[derive(Serialize)]
struct ShownGuide {
    name: &'static str,
    moment: Moment,
    #[serde(skip_serializing_if = "Option::is_none")]
    held_out: Option<HeldOut>,
    bytes: usize,
}

fn placeholder(name: &str) -> Result<Gathered> {
    Ok(serde_json::from_value(json!({ "name": name, "bytes": 0 }))?)
}

fn build_for_a_placeholder(arm: &Arm, task: Task<'_>, plans: Option<&Plans>) -> Result<Built> {
    Ok(arm.build(Session {
        unit: UnitId(0),
        attempt: 1,
        task,
        picked_worker: None,
        issue: placeholder(ASSIGNMENT)?,
        pictures: &[],
        corrections: None,
        previous: None,
        guides_called_for: &arm.guides.called_for_with(placeholder)?,
        plans,
    }))
}

impl Shown {
    fn of(arm: &Arm, default_worker: ClaudeCode) -> Result<Shown> {
        let issue = wf::issue_key(PLACEHOLDER_REPO, PLACEHOLDER_NUMBER);
        let plans = arm
            .three_plans
            .as_ref()
            .map(|three_plans| three_plans.handed_with(placeholder))
            .transpose()?;
        let Built {
            ask,
            rules,
            guides: _,
        } = build_for_a_placeholder(
            arm,
            Task::Work {
                issue: &issue,
                feedback: "",
            },
            plans.as_ref(),
        )?;
        let planners = arm
            .three_plans
            .as_ref()
            .map(|three_plans| -> Result<ShownPlanners> {
                let task = Task::Plan {
                    three_plans,
                    issue: &issue,
                };
                let Built { ask, .. } = build_for_a_placeholder(arm, task, None)?;
                Ok(ShownPlanners {
                    count: three_plans.planners,
                    time_limit: ask.time_limit,
                    sent_prompt: ask.prompt_as_sent(),
                })
            })
            .transpose()?;
        let sent_prompt = ask.prompt_as_sent();
        let adds = |take_away: &dyn Fn(&mut Ask)| {
            let mut without = ask.clone();
            take_away(&mut without);
            sent_prompt
                .len()
                .saturating_sub(without.prompt_as_sent().len())
        };
        let shown_run = |run: &Run, bytes| ShownRun {
            name: run.name.clone(),
            command: lane::shell_join(&run.command),
            time_limit: run.time_limit,
            bytes,
        };
        let chosen = ask.worker.clone().unwrap_or_default();
        Ok(Shown {
            name: arm.name.clone(),
            fingerprint: arm.fingerprint(&default_worker),
            worker: ShownWorker {
                name: chosen.name.unwrap_or_else(|| "default".to_owned()),
                model: chosen.model.unwrap_or(default_worker.model),
                effort: chosen.effort.or(default_worker.effort),
                hidden_tool: arm.hidden_tool(),
            },
            time_limit: ask.time_limit,
            rules_bytes: rules.len(),
            rules: arm
                .rules
                .iter()
                .map(|rule| ShownRule {
                    id: rule.id,
                    sentence: rule.sentence,
                    bytes: rule.sentence.len(),
                })
                .collect(),
            checks_bytes: adds(&|ask| ask.may_run.clear()),
            checks: ask
                .may_run
                .iter()
                .map(|check| {
                    let bytes = adds(&|ask| ask.may_run.retain(|kept| kept != check));
                    shown_run(&Run::from(check), bytes)
                })
                .collect(),
            jobs_bytes: adds(&|ask| ask.may_start.clear()),
            jobs: ask
                .may_start
                .iter()
                .map(|job| shown_run(job, adds(&|ask| ask.may_start.retain(|kept| kept != job))))
                .collect(),
            proves_bytes: adds(&|ask| ask.may_prove.clear()),
            proves: ask
                .may_prove
                .iter()
                .map(|run| shown_run(run, adds(&|ask| ask.may_prove.retain(|kept| kept != run))))
                .collect(),
            first_inputs_bytes: adds(&|ask| ask.read_first.clear()),
            first_inputs: ShownInputs {
                work: arm
                    .first_inputs
                    .work
                    .iter()
                    .map(|input| input.file_name())
                    .collect(),
                fix: arm
                    .first_inputs
                    .fix
                    .iter()
                    .map(|input| input.file_name())
                    .collect(),
            },
            guides: arm
                .guides
                .iter()
                .map(|placed| ShownGuide {
                    name: &placed.guide.name,
                    moment: placed.moment,
                    held_out: placed.held_out,
                    bytes: match placed.moment {
                        Moment::Never => 0,
                        Moment::UpFront | Moment::Cue | Moment::Edit | Moment::OwnCue => {
                            placed.guide.body.len()
                        }
                    },
                })
                .collect(),
            other_guides: arm.guides.others(),
            plan_tool_bytes: arm.plan_first.as_ref().map(|plan| {
                let tool = plan.tool();
                tool.description.len() + tool.input_schema.to_string().len()
            }),
            planners,
            asks_once_for: ask.asks_once_for,
            differences_from_current: Differences::between(&Catalog::offered().current(), arm),
            prompt_bytes: ask.prompt.len(),
            sent_prompt_bytes: sent_prompt.len(),
            sent_prompt,
        })
    }

    fn human(&self) -> String {
        let mut parts = vec![format!("{}  {}", self.name, self.fingerprint)];
        parts.push(self.worker.human(self.time_limit));
        parts.push(section(
            format!("Rules, {} bytes", self.rules_bytes),
            self.rules
                .iter()
                .map(|rule| format!("{}  {}  ({} bytes)", rule.id, rule.sentence, rule.bytes)),
        ));
        for (what, bytes, runs) in [
            ("Checks", self.checks_bytes, &self.checks),
            ("Jobs", self.jobs_bytes, &self.jobs),
            ("Commands new_tests runs", self.proves_bytes, &self.proves),
        ] {
            parts.push(section(
                format!("{what}, adding {bytes} bytes to the prompt"),
                runs.iter().map(ShownRun::human),
            ));
        }
        parts.push(section(
            format!(
                "First inputs, adding {} bytes to the prompt beside what each file holds",
                self.first_inputs_bytes
            ),
            [
                format!(
                    "a work session: {}",
                    listed(self.first_inputs.work.iter().copied())
                ),
                format!(
                    "a fix session: {}",
                    listed(self.first_inputs.fix.iter().copied())
                ),
            ],
        ));
        parts.push(section(
            "Guides".to_owned(),
            self.guides.iter().map(ShownGuide::human).chain(
                (self.other_guides == Moment::OwnCue).then(|| {
                    format!("every other guide of the checkout a session works in  {OWN_CUE}")
                }),
            ),
        ));
        if let Some(bytes) = self.plan_tool_bytes {
            parts.push(format!(
                "Tool {}, {bytes} bytes: a plan is taken before any edit",
                crate::plan_first::TOOL
            ));
        }
        if let Some(planners) = &self.planners {
            parts.push(format!(
                "Planners: {} read-only sessions before the first work session, one after another, each for at most {:#} and asked the same {} bytes\n\n{}",
                planners.count,
                planners.time_limit,
                planners.sent_prompt.len(),
                planners.sent_prompt
            ));
        }
        parts.push(format!(
            "Tools a first work session is asked for once before done: {}",
            listed(self.asks_once_for.iter().map(String::as_str))
        ));
        let Differences {
            changes,
            no_change_names,
        } = &self.differences_from_current;
        parts.push(section(
            format!("Differences from {CURRENT}"),
            changes.iter().chain(no_change_names).cloned(),
        ));
        parts.push(format!(
            "Prompt for a first attempt at a made-up issue, {} bytes: {} from the arm, then {} from wf\n\n{}",
            self.sent_prompt_bytes,
            self.prompt_bytes,
            self.sent_prompt_bytes.saturating_sub(self.prompt_bytes),
            self.sent_prompt
        ));
        parts.join("\n\n")
    }
}

impl ShownWorker {
    fn human(&self, time_limit: SignedDuration) -> String {
        let effort = self
            .effort
            .map(|effort| format!(" at effort {}", effort.name()))
            .unwrap_or_default();
        let hidden = self
            .hidden_tool
            .map(|tool| format!(", with wf's tool {tool} hidden"))
            .unwrap_or_default();
        format!(
            "Worker {}: {}{effort}, for at most {time_limit:#}{hidden}",
            self.name, self.model
        )
    }
}

impl ShownRun {
    fn human(&self) -> String {
        format!(
            "{}  {}  limit {:#}  ({} bytes)",
            self.name, self.command, self.time_limit, self.bytes
        )
    }
}

impl ShownGuide {
    fn human(&self) -> String {
        let moment = match self.moment {
            Moment::Never => {
                let why = self.held_out.map(
                    |HeldOut {
                         why, until_closed, ..
                     }| { format!(" until {until_closed} is closed: {why}") },
                );
                return format!("{}  never given{}", self.name, why.unwrap_or_default());
            }
            Moment::UpFront => "up front, in the prompt",
            Moment::Cue => "behind a cue, when the issue calls for it",
            Moment::Edit => "at the first edit under its paths",
            Moment::OwnCue => OWN_CUE,
        };
        format!("{}  {moment}  ({} bytes)", self.name, self.bytes)
    }
}

fn section(title: String, lines: impl IntoIterator<Item = String>) -> String {
    let lines: Vec<String> = lines
        .into_iter()
        .map(|line| format!("\n  {line}"))
        .collect();
    match lines[..] {
        [] => format!("{title}: none"),
        _ => format!("{title}:{}", lines.concat()),
    }
}

#[cfg(test)]
mod tests;
