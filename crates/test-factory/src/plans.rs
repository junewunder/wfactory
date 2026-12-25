use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use jiff::Timestamp;
use lane::{COULD_NOT_RUN, Clock, VirtualClock};
use os::{End, How, JobSpec, Observed, SETUP_EXIT_CODES};
use store::Store;
use tracker::UnitId;
use uuid::Uuid;

use crate::session::{PROGRAM, Session};
use crate::step::{Step, name_of};

pub const MOST_JOBS: u32 = 200;
const RUN_FOR_REAL: [&str; 2] = ["gh", "git"];
const STEPS_ANSWERED_ONCE: &str = "run";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    code: i32,
    output: String,
}

impl Answer {
    pub fn passes() -> Answer {
        Answer::exits(0, "")
    }

    pub fn fails(output: &str) -> Answer {
        Answer::exits(1, output)
    }

    pub fn exits(code: i32, output: &str) -> Answer {
        Answer {
            code,
            output: output.to_owned(),
        }
    }

    fn no_verdict(&self, spec: &JobSpec) -> bool {
        let fence_failed = spec.sandbox.is_some() && SETUP_EXIT_CODES.contains(&self.code);
        fence_failed || COULD_NOT_RUN.contains(&self.code)
    }
}

type Judges = Arc<dyn Fn(&Path) -> Answer + Send + Sync>;

pub enum Answers {
    InTurn {
        left: VecDeque<Answer>,
        last: Option<(String, Answer)>,
    },
    Judged(Judges),
}

pub struct Told {
    pub unit: UnitId,
    pub prompt: String,
}

pub struct Plans {
    pub db: PathBuf,
    pub root: PathBuf,
    pub clock: Arc<VirtualClock>,
    pub sessions: VecDeque<Session>,
    pub answers: BTreeMap<String, Answers>,
    pub at_base: BTreeMap<String, Answer>,
    pub told: Vec<Told>,
    pub jobs: BTreeMap<Option<(i64, u32)>, u32>,
}

impl Plans {
    pub fn play(&mut self, spec: &JobSpec) -> Vec<Observed> {
        let attempt = Step::latest(&self.db).map(|step| (step.unit, step.attempt));
        let jobs = self.jobs.entry(attempt).or_default();
        *jobs += 1;
        assert!(
            *jobs <= MOST_JOBS,
            "one attempt started {MOST_JOBS} jobs and did not come to rest: it was on {}. Give the program an end",
            Step::told(&self.db)
        );
        let program = spec.command.first().map_or("", String::as_str);
        let answer = if program == PROGRAM {
            self.holds_a_session(spec)
        } else {
            self.answer_to(spec, program)
        };
        let printed = std::fs::write(&spec.output, &answer.output);
        printed.unwrap();
        vec![Observed::Ended(End {
            how: How::Exited { code: answer.code },
            ended_at: None,
            memory_peak: None,
            cpu_ns: None,
            timed_out: false,
            asleep: None,
        })]
    }

    fn holds_a_session(&mut self, spec: &JobSpec) -> Answer {
        let number = |name: &str| spec.env[name].parse::<i64>().unwrap();
        let unit = UnitId(number(lane::WF_UNIT));
        let attempt = u32::try_from(number(lane::WF_ATTEMPT)).unwrap();
        let effect = number(lane::WF_EFFECT);
        let prompt = std::fs::read_to_string(&spec.env[lane::WF_PROMPT_FILE]).unwrap();
        let session = self.sessions.pop_front();
        let Some(session) = session else {
            panic!(
                "{} starts a session, and none is planned: say what it does with world.session(...). It is told:\n{prompt}",
                Step::told(&self.db)
            );
        };
        self.told.push(Told { unit, prompt });
        for act in &session.does {
            act(&spec.dir);
        }
        let now: Timestamp = self.clock.now();
        let mut store = Store::open(&self.db, Uuid::nil()).unwrap();
        if !session.finds.is_empty() {
            lane::submit_fix(&mut store, unit, attempt, effect, &session.finds, now).unwrap();
        }
        if let Some((outcome, report)) = &session.says {
            let mut submits =
                || lane::submit(&mut store, unit, attempt, effect, *outcome, report, now);
            match submits() {
                Err(lane::Error::AskedToCallFirst { .. }) => submits(),
                other => other,
            }
            .unwrap();
        }
        Answer::passes()
    }

    fn answer_to(&mut self, spec: &JobSpec, program: &str) -> Answer {
        let command = lane::shell_join(&spec.command);
        let named = name_of(&self.db, &spec.command);
        let name = [named.as_deref(), Some(&command)]
            .into_iter()
            .flatten()
            .find(|name| self.answers.contains_key(*name) || self.at_base.contains_key(*name))
            .map(str::to_owned);
        let step = Step::latest(&self.db);
        let at_base = step
            .as_ref()
            .is_some_and(|step| step.judges_the_base(&self.db));
        if at_base && let Some(answer) = name.as_ref().and_then(|name| self.at_base.get(name)) {
            return answer.clone();
        }
        let answers = name.and_then(|name| self.answers.get_mut(&name));
        let Some(answers) = answers else {
            let called = Path::new(program)
                .file_name()
                .and_then(|name| name.to_str());
            if called.is_some_and(|called| RUN_FOR_REAL.contains(&called)) {
                return runs(spec);
            }
            panic!(
                "{} runs `{command}`, and no answer is planned: say how it ends with world.check({:?}, ...)",
                Step::told(&self.db),
                named.as_deref().unwrap_or(&command)
            );
        };
        match answers {
            Answers::Judged(judges) => judges(&spec.dir),
            Answers::InTurn { .. } if at_base => Answer::passes(),
            Answers::InTurn { left, last } => {
                let answered_once = step
                    .as_ref()
                    .is_some_and(|step| step.kind == STEPS_ANSWERED_ONCE);
                let files = files_judged(step.as_ref(), &self.root, &spec.dir);
                if let Some((judged, answer)) = last {
                    let stands = !answered_once && !answer.no_verdict(spec) && *judged == files;
                    if left.is_empty() || stands {
                        return answer.clone();
                    }
                }
                let answer = left.pop_front().unwrap();
                *last = Some((files, answer.clone()));
                answer
            }
        }
    }
}

fn runs(spec: &JobSpec) -> Answer {
    let words = spec.command_in_dir();
    let ran = Command::new(&words[0])
        .args(&words[1..])
        .current_dir(&spec.dir)
        .env_clear()
        .envs(&spec.env)
        .output()
        .unwrap();
    let printed = [ran.stdout, ran.stderr].concat();
    Answer::exits(
        ran.status.code().unwrap_or(1),
        &String::from_utf8_lossy(&printed),
    )
}

fn files_judged(step: Option<&Step>, root: &Path, tree: &Path) -> String {
    let (dir, commit) = match step.and_then(Step::commit) {
        Some(commit) => (root, commit),
        None => (tree, "HEAD"),
    };
    let shown = Command::new("git")
        .args(["rev-parse", &format!("{commit}^{{tree}}")])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&shown.stdout).into_owned()
}
