mod watched;

use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use clap::ValueEnum;
use jiff::{SignedDuration, Timestamp};
use lane::ListedWords;
use serde::Serialize;
use tracker::Acting;

use super::Factory;
use crate::cli::{AllowArgs, GuardsCommand, WayArgs};
use crate::describe::first_sentence;
use crate::guard::packs::{DeclaredGuard, Way};
use crate::guard::refusals::{Allowance, AllowedBy, Refusal, allow};
use crate::guard::ways::{self, MainsCode, Ways};
use crate::guard::{ALLOWS_ITSELF, Answer, FIRED_EVENT, Guard};
use crate::hook::App;
use crate::log_path;
use crate::mcp::how_a_person_adds_the_hook;
use crate::output::{Output, Render};
use crate::up::local_time;

const FIRED_WITHIN: SignedDuration = SignedDuration::from_hours(30 * 24);
const ASKS: &str = "ask a person, or refuse where the app cannot ask";
const DROPPED: &str = "dropped";

#[derive(Serialize)]
struct Allowed {
    code: String,
    session: String,
    guards: Vec<String>,
    call: Option<String>,
    quiet: bool,
    until: Timestamp,
    #[serde(skip)]
    says: String,
}

impl Allowed {
    fn of(refusal: Refusal, quiet: bool) -> Allowed {
        let until = local_time(refusal.until);
        let session = &refusal.session;
        let says = if quiet {
            format!(
                "{} says nothing in session {session} until {until}",
                refusal.guards_in_words()
            )
        } else {
            format!(
                "session {session} may run this once until {until}, so tell it to try again: {}",
                refusal.call_in_short()
            )
        };
        Allowed {
            says,
            quiet,
            code: refusal.code,
            session: refusal.session,
            guards: refusal.guards.into_iter().collect(),
            call: refusal.words,
            until: refusal.until,
        }
    }
}

impl Render for Allowed {
    fn human(&self) -> String {
        self.says.clone()
    }
}

fn allow_one(
    args: &AllowArgs,
    acting: &Acting,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let AllowArgs {
        code, quiet_for, ..
    } = args;
    let allowance = quiet_for.map_or(Allowance::Once, Allowance::QuietFor);
    let by = AllowedBy {
        name: acting.name(),
        why: acting.reason(),
    };
    let refusal = allow(state_dir, code, allowance, by, now)?;
    out.show(&Allowed::of(refusal, quiet_for.is_some()))?;
    Ok(ExitCode::SUCCESS)
}

#[derive(Serialize)]
struct SetHere<'a> {
    guard: &'a str,
    way: Way,
    code_says: Option<Way>,
    by: &'a str,
    why: &'a str,
    #[serde(skip)]
    says: String,
}

impl Render for SetHere<'_> {
    fn human(&self) -> String {
        self.says.clone()
    }
}

#[derive(Serialize)]
struct GuardsShown {
    guards: Vec<GuardShown>,
    listed_words: usize,
    #[serde(skip)]
    lists: ListedWords,
    #[serde(skip)]
    in_no_app: Vec<String>,
    #[serde(skip)]
    has_no_guard: bool,
    #[serde(skip)]
    how_to_add_the_hook: Option<String>,
}

#[derive(Serialize)]
struct GuardShown {
    guard: String,
    stops: String,
    answer: String,
    dropped: bool,
    softened: bool,
    watching: bool,
    set_on_this_machine: bool,
    packs: Vec<String>,
    by_wf: bool,
    new_until: Option<Timestamp>,
    fired_in_30_days: usize,
    apps: Vec<String>,
    #[serde(skip)]
    is_in_a_file: bool,
}

impl GuardShown {
    fn heading(&self) -> String {
        let mut marks = Vec::new();
        if self.dropped {
            marks.push(String::from(DROPPED));
        }
        if let Some(until) = self.new_until {
            marks.push(format!("new until {}", local_time(until)));
        }
        if marks.is_empty() {
            self.guard.clone()
        } else {
            format!("{} ({})", self.guard, marks.join(", "))
        }
    }

    fn answers(&self) -> String {
        if self.dropped {
            String::from("nothing, since the factory drops it")
        } else if self.watching {
            let by = if self.set_on_this_machine {
                "guards watch on this machine"
            } else {
                "the factory"
            };
            format!(
                "nothing, since {by} has it only watch: guards watched shows what it would have stopped"
            )
        } else if self.set_on_this_machine {
            format!("{}, set by guards strict on this machine", self.answer)
        } else if self.softened {
            format!("{}, softened by the factory", self.answer)
        } else if self.answer == Answer::Ask.to_string() {
            String::from(ASKS)
        } else {
            self.answer.clone()
        }
    }

    fn comes_from(&self) -> String {
        match self.packs.as_slice() {
            _ if self.by_wf => String::from("wf, beside any other guard"),
            [] if self.is_in_a_file => String::from(harness_file::FILE),
            [] => String::from("the factory's own"),
            [pack] => format!("the pack {pack}"),
            packs => format!("the packs {}", packs.join(", ")),
        }
    }

    fn lines(&self) -> String {
        let fired = match self.fired_in_30_days {
            0 => String::from("never"),
            1 => String::from("once"),
            times => format!("{times} times"),
        };
        let apps = if self.apps.is_empty() {
            String::from("no app")
        } else {
            self.apps.join(", ")
        };
        format!(
            "{}\n  stops    {}\n  answer   {}\n  from     {}\n  fired    {fired} in the last 30 days\n  holds in {apps}",
            self.heading(),
            self.stops,
            self.answers(),
            self.comes_from(),
        )
    }
}

impl GuardsShown {
    fn lists_in_words(&self) -> Option<String> {
        let ListedWords {
            lists,
            lists_not_read,
            lines_not_read,
            ref settings_not_read,
            ..
        } = self.lists;
        if !settings_not_read.is_empty() {
            return Some(format!(
                "Words you listed to keep out of public places: not known. {}",
                settings_not_read.join("; ")
            ));
        }
        if lists == 0 {
            return None;
        }
        let mut said = format!(
            "Words you listed to keep out of public places: {}.",
            self.listed_words
        );
        if lists_not_read > 0 {
            said.push_str(&format!(
                " Lists that cannot be read: {lists_not_read}. Give git config {} the whole path of a file.",
                lane::LIST_SETTING
            ));
        }
        if lines_not_read > 0 {
            said.push_str(&format!(" Patterns that cannot be read: {lines_not_read}."));
        }
        Some(said)
    }
}

impl Render for GuardsShown {
    fn human(&self) -> String {
        if self.has_no_guard {
            return String::from(
                "This factory has no guard: name a pack with Factory::guard_pack, or declare one with Factory::guard or as [[guard]] in a wf.toml it reads.",
            );
        }
        let mut parts: Vec<String> = self.guards.iter().map(GuardShown::lines).collect();
        if let Some(how) = &self.how_to_add_the_hook {
            parts.push(format!(
                "Whether an app asks these guards is not known here: {how}."
            ));
        } else if !self.in_no_app.is_empty() {
            parts.push(format!(
                "No guard holds in {}: this checkout has no hook of this factory for it, which mcp --install writes.",
                self.in_no_app.join(" or ")
            ));
        }
        parts.extend(self.lists_in_words());
        parts.join("\n\n")
    }
}

fn times_fired(state_dir: &Path, now: Timestamp) -> anyhow::Result<BTreeMap<String, usize>> {
    let log = log_path(state_dir);
    let mut fired = BTreeMap::new();
    if !log.exists() {
        return Ok(fired);
    }
    let since = now.checked_sub(FIRED_WITHIN)?;
    let events = logdb::Reader::open(&log, None)
        .and_then(|reader| {
            reader.events(&logdb::Filter {
                name: Some(FIRED_EVENT.to_owned()),
                since_micros: Some(since.as_microsecond()),
                limit: u32::MAX,
                ..logdb::Filter::default()
            })
        })
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    for event in events {
        if event.fields["watching"] == true {
            continue;
        }
        if let Some(guard) = event.fields["guard"].as_str() {
            *fired.entry(guard.to_owned()).or_default() += 1;
        }
    }
    Ok(fired)
}

impl Factory {
    pub(super) fn guards_command(
        &self,
        command: &GuardsCommand,
        acting: &Acting,
        state_dir: &Path,
        now: Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        match command {
            GuardsCommand::Allow(args) => allow_one(args, acting, state_dir, now, out),
            GuardsCommand::List => {
                out.show(&self.guards_shown(state_dir, now)?)?;
                Ok(ExitCode::SUCCESS)
            }
            GuardsCommand::Strict(args) => {
                self.set_way(args, Way::Strict, acting, (state_dir, now), out)
            }
            GuardsCommand::Watch(args) => {
                self.set_way(args, Way::Watching, acting, (state_dir, now), out)
            }
            GuardsCommand::Watched => {
                let shown = self.guards_watched(state_dir, now)?;
                out.show(&shown)?;
                let told = &shown.ended_by_the_code;
                if !told.is_empty()
                    && let Some(code) = MainsCode::running(state_dir)
                {
                    ways::note_told(&code, told, state_dir, now)?;
                }
                Ok(ExitCode::SUCCESS)
            }
            GuardsCommand::InstallGitHooks(args) => {
                let install = self.install()?;
                let here = std::env::current_dir().context("cannot read the current directory")?;
                out.show(&if args.remove {
                    install.remove_git_hooks(&here)?
                } else {
                    install.write_git_hooks(&here)?
                })?;
                Ok(ExitCode::SUCCESS)
            }
        }
    }

    fn set_way(
        &self,
        WayArgs { guard, .. }: &WayArgs,
        way: Way,
        acting: &Acting,
        (state_dir, now): (&Path, Timestamp),
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let by = AllowedBy {
            name: acting.name(),
            why: acting.reason(),
        };
        let code = MainsCode::or_refused(state_dir)?;
        ways::set(&code, &self.guards, guard, way, by, (state_dir, now))?;
        let does = match way {
            Way::Watching => "only watches",
            Way::Strict | Way::Softened => "answers as it was declared to",
        };
        out.show(&SetHere {
            guard,
            way,
            code_says: self.guards.way_of(guard),
            by: by.name,
            why: by.why,
            says: format!(
                "{guard} {does} on this machine from the next call on, until the main checkout's code changes how it sets {guard}"
            ),
        })?;
        Ok(ExitCode::SUCCESS)
    }

    fn is_set_here(&self, guard: &Guard, here: &Ways) -> bool {
        self.guards
            .way_of(&guard.name)
            .is_some_and(|code_says| here.way_here(&guard.name, code_says).is_some())
    }

    fn guards_shown(&self, state_dir: &Path, now: Timestamp) -> anyhow::Result<GuardsShown> {
        let fired = times_fired(state_dir, now)?;
        let here = ways::looked_at(&self.guards, state_dir, now)?;
        let seen = self.guards.note_what_is_new(state_dir, now)?;
        let top = crate::logging::toplevel_by_files_or_git();
        let hooked = top
            .zip(self.entries().ok())
            .map(|(top, install)| install.apps_asked_before_a_tool(&top))
            .unwrap_or_default();
        let in_files = self.read_from_files().guards;
        let shown = |guard: &Guard, answer: Answer, from: Option<&DeclaredGuard>| {
            let dropped = from.is_some_and(|declared| self.guards.is_dropped(declared));
            let way = from.map_or(Way::Strict, |declared| {
                self.guards.way_in_force(declared, &here)
            });
            GuardShown {
                guard: guard.name.clone(),
                stops: first_sentence(&guard.advice.reason),
                answer: answer.to_string(),
                dropped,
                softened: way == Way::Softened,
                watching: way == Way::Watching && !dropped,
                set_on_this_machine: !dropped && from.is_some() && self.is_set_here(guard, &here),
                packs: from.map_or_else(Vec::new, |declared| declared.packs.clone()),
                by_wf: from.is_none_or(DeclaredGuard::is_of_wf),
                is_in_a_file: in_files.contains(&guard.name),
                new_until: from.and_then(|declared| seen.new_until(declared, now)),
                fired_in_30_days: fired.get(&guard.name).copied().unwrap_or_default(),
                apps: if dropped {
                    Vec::new()
                } else {
                    hooked.iter().map(App::to_string).collect()
                },
            }
        };
        let mut guards: Vec<GuardShown> = self
            .guards
            .all()
            .iter()
            .map(|declared| {
                let answer = if self.guards.way_in_force(declared, &here) == Way::Softened {
                    Answer::Warn
                } else {
                    declared.guard.answer
                };
                shown(&declared.guard, answer, Some(declared))
            })
            .collect();
        let of_wf = self.guards_and_the_one_on_allowing(&here);
        guards.extend(
            of_wf
                .iter()
                .map(|held| &held.guard)
                .filter(|guard| guard.name == ALLOWS_ITSELF)
                .map(|guard| shown(guard, guard.answer, None)),
        );
        let here = std::env::current_dir().context("cannot read the current directory")?;
        let lists = lane::listed_words(&here);
        Ok(GuardsShown {
            listed_words: lists.words.len(),
            lists,
            has_no_guard: guards.is_empty(),
            how_to_add_the_hook: self
                .is_plain_wf()
                .then(|| how_a_person_adds_the_hook(&self.name)),
            in_no_app: App::value_variants()
                .iter()
                .filter(|app| !hooked.contains(app))
                .map(App::to_string)
                .collect(),
            guards,
        })
    }
}
