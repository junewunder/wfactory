use std::path::Path;

use experiments::{
    Adopted, Adoptions, ArmSessions, DefaultArm, FEWEST_JUDGED_SESSIONS, LookBack, LookBacks,
    LookedBack,
};
use mining::{ArmsGiven, Calls, Change, FrictionName, HadIt, SessionsGiven, StateLog};
use wf::anyhow::Result;
use wf::{Hand, SignedDuration, Timestamp, Value, json};

pub const FUNCTION: &str = "look-back-at-adoptions";
pub const EVERY: SignedDuration = SignedDuration::from_hours(1);

pub struct Looks(Vec<Look>);

struct Look {
    friction: String,
    seen: Seen,
}

enum Seen {
    NoSuchFriction,
    Sessions {
        before: ArmSessions,
        after: ArmSessions,
        recorded_at: Option<Timestamp>,
    },
}

struct Log {
    log: StateLog,
    given: ArmsGiven,
    calls: Option<Calls>,
}

struct Looking<'a> {
    state_dir: &'a Path,
    recorded: Vec<LookBack>,
    log: Option<Log>,
}

pub fn record_what_can_be_told(hand: &mut Hand<'_>) -> Result<()> {
    let adoptions = Adoptions::of_checkout(hand.root()?).all()?;
    let kept = LookBacks::of_state_dir(hand.state_dir());
    let looks = at_each(&adoptions, hand.state_dir())?;
    for (adopted, looks) in adoptions.iter().zip(looks) {
        let (Some(arm), Some(Looks(looks))) = (&adopted.adoption.default_arm, looks) else {
            continue;
        };
        for Look { friction, seen } in looks {
            if let Seen::Sessions {
                before,
                after,
                recorded_at: None,
            } = seen
                && LookedBack::at(&before, &after) == LookedBack::Compared
            {
                kept.record_once(&LookBack {
                    adoption: adopted.adoption.id(),
                    default_arm: arm.clone(),
                    friction,
                    before,
                    after,
                    recorded_at: hand.now(),
                })?;
            }
        }
    }
    Ok(())
}

pub fn at_each(adoptions: &[Adopted], state_dir: &Path) -> Result<Vec<Option<Looks>>> {
    let mut looking = Looking {
        state_dir,
        recorded: LookBacks::of_state_dir(state_dir).all()?,
        log: None,
    };
    adoptions
        .iter()
        .map(|adopted| {
            let Some(arm) = &adopted.adoption.default_arm else {
                return Ok(None);
            };
            frictions_targeted_by(adopted)
                .into_iter()
                .map(|friction| looking.look(adopted, arm, friction))
                .collect::<Result<Vec<Look>>>()
                .map(|looks| Some(Looks(looks)))
        })
        .collect()
}

fn frictions_targeted_by(adopted: &Adopted) -> Vec<&str> {
    let mut targeted: Vec<&str> = Vec::new();
    for friction in adopted
        .evidence
        .iter()
        .filter_map(|it| it.friction.as_deref())
    {
        if !targeted.contains(&friction) {
            targeted.push(friction);
        }
    }
    targeted
}

impl Looking<'_> {
    fn look(&mut self, adopted: &Adopted, arm: &DefaultArm, friction: &str) -> Result<Look> {
        let recorded = self
            .recorded
            .iter()
            .find(|one| one.answers(adopted.adoption.id(), arm, friction));
        let seen = if let Some(one) = recorded {
            Seen::Sessions {
                before: one.before,
                after: one.after,
                recorded_at: Some(one.recorded_at),
            }
        } else if let Ok(name) = friction.parse::<FrictionName>() {
            let [before, after] = self.log()?.sessions(arm, &name)?;
            Seen::Sessions {
                before,
                after,
                recorded_at: None,
            }
        } else {
            Seen::NoSuchFriction
        };
        Ok(Look {
            friction: friction.to_owned(),
            seen,
        })
    }

    fn log(&mut self) -> Result<&mut Log> {
        let log = match self.log.take() {
            Some(log) => log,
            None => {
                let log = crate::friction_log::open(self.state_dir)?;
                Log {
                    given: log.arms_given()?,
                    log,
                    calls: None,
                }
            }
        };
        Ok(self.log.insert(log))
    }
}

impl Log {
    fn sessions(&mut self, arm: &DefaultArm, friction: &FrictionName) -> Result<[ArmSessions; 2]> {
        let sides = [&arm.fingerprint_before, &arm.fingerprint_after].map(String::as_str);
        let [before, after] = sides.map(|side| self.given.sessions_started(side));
        if after == 0 {
            return Ok([before, after].map(|started| ArmSessions {
                started,
                judged: 0,
                matching: 0,
            }));
        }
        let calls = match self.calls.take() {
            Some(calls) => calls,
            None => self.log.calls(None, &[])?,
        };
        let calls = self.calls.insert(calls);
        Ok(self.given.sessions_with(friction, calls, sides).map(
            |SessionsGiven {
                 started,
                 judged,
                 matching,
             }| ArmSessions {
                started,
                judged,
                matching,
            },
        ))
    }
}

impl Looks {
    pub fn lines(&self) -> Vec<String> {
        if self.0.is_empty() {
            return vec![String::from(
                "  look back: no experiment it rests on names a friction, so there is none to measure",
            )];
        }
        self.0
            .iter()
            .map(|look| format!("  look back at {}: {}", look.friction, look.seen.in_words()))
            .collect()
    }

    pub fn as_json(&self) -> Value {
        self.0.iter().map(Look::as_json).collect()
    }
}

impl Look {
    fn as_json(&self) -> Value {
        match &self.seen {
            Seen::NoSuchFriction => {
                json!({ "friction": self.friction, "answer": "no_such_friction" })
            }
            Seen::Sessions {
                before,
                after,
                recorded_at,
            } => {
                let answer = LookedBack::at(before, after);
                let mut shown = json!({ "friction": self.friction, "answer": answer });
                if answer != LookedBack::NotActiveYet {
                    shown["before"] = side_as_json(before);
                    shown["after"] = side_as_json(after);
                    shown["recorded_at"] = json!(recorded_at);
                }
                if answer == LookedBack::Compared {
                    shown["change"] = json!(change(before, after));
                }
                shown
            }
        }
    }
}

impl Seen {
    fn in_words(&self) -> String {
        let (before, after, recorded_at) = match self {
            Seen::NoSuchFriction => {
                return String::from(
                    "friction list gives no friction such a name, so it cannot be measured",
                );
            }
            Seen::Sessions {
                before,
                after,
                recorded_at,
            } => (before, after, recorded_at),
        };
        match LookedBack::at(before, after) {
            LookedBack::NotActiveYet => {
                String::from("not active yet: no session has started under the later fingerprint")
            }
            LookedBack::TooFewSessions => format!(
                "too few sessions: {} before and {} after, and it needs {FEWEST_JUDGED_SESSIONS} judged on each side",
                judged(before),
                judged(after)
            ),
            LookedBack::Compared => format!(
                "before {}, after {}; {}; {}",
                rate(before),
                rate(after),
                change(before, after).human(had_it(before), had_it(after)),
                recorded_at.map_or_else(
                    || format!("the scheduled function {FUNCTION} has yet to record it"),
                    |at| format!("recorded {}", at.strftime("%Y-%m-%d %H:%M UTC"))
                )
            ),
        }
    }
}

fn had_it(side: &ArmSessions) -> HadIt {
    HadIt {
        sessions: side.matching,
        judged: side.judged,
    }
}

fn change(before: &ArmSessions, after: &ArmSessions) -> Change {
    Change::between(had_it(before), had_it(after), FEWEST_JUDGED_SESSIONS)
}

fn judged(side: &ArmSessions) -> String {
    format!("{} judged of {} started", side.judged, side.started)
}

fn rate(side: &ArmSessions) -> String {
    format!(
        "{} of {} judged sessions had it ({:.0}%, {} started)",
        side.matching,
        side.judged,
        side.rate().unwrap_or_default() * 100.0,
        side.started
    )
}

fn side_as_json(side: &ArmSessions) -> Value {
    let mut shown = json!(side);
    shown["rate"] = json!(side.rate());
    shown
}
