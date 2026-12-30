use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use os::{JOB_PREFIX, JobName, ListedProcess, System};
use regex::RegexBuilder;
use wf::guard::{Advice, Answer, Found};
use wf::report::one_line;
use wf::shell_join;

use super::here::Machine;
use super::words::{Kill, OnAnotherMachine, Selection, Target, as_the_system_keeps_it};
use super::{USUAL_SHELL, checkout_around};

const NAMED_AT_MOST: usize = 20;
const TAKES_IN_ANCESTORS_ON_MACOS: &str = "-a";
const LEAVE_THE_SHELL_OUT: &str =
    "With -A, pkill and pgrep leave out the shell that runs them and all it runs under.";

pub struct Session {
    pub system: System,
    pub app: Option<u32>,
    pub app_program: Option<&'static str>,
    pub asker: u32,
    pub shell: String,
    pub command: String,
    pub folder: PathBuf,
    pub checkouts: Vec<PathBuf>,
    pub job_prefix: Option<String>,
    pub factory: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum NotToBeKilled {
    TheApp,
    AnAncestorOfTheApp,
    AJob { name: String, stop: Option<String> },
    OfAnotherSession,
    InAnotherCheckout,
}

impl NotToBeKilled {
    fn in_words(&self) -> String {
        match self {
            NotToBeKilled::TheApp => String::from("the agent app this session runs in"),
            NotToBeKilled::AnAncestorOfTheApp => {
                String::from("what the agent app of this session runs under")
            }
            NotToBeKilled::AJob { name, .. } => format!("part of wf's job {name}"),
            NotToBeKilled::OfAnotherSession => String::from("part of another agent session"),
            NotToBeKilled::InAnotherCheckout => {
                String::from("someone else's, as its folder lies in another checkout")
            }
        }
    }
}

pub fn matches(selection: &Selection, name: &str, command_line: &str) -> bool {
    let text = if selection.full { command_line } else { name };
    selection.patterns.is_empty()
        || selection.patterns.iter().any(|pattern| {
            let whole = if selection.exact {
                format!("^(?:{pattern})$")
            } else {
                pattern.clone()
            };
            RegexBuilder::new(&whole)
                .case_insensitive(selection.ignores_case)
                .dot_matches_new_line(true)
                .build()
                .map_or_else(|_| text.contains(pattern), |regex| regex.is_match(text))
        })
}

pub fn name_of(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

fn program_of(process: &ListedProcess) -> &str {
    name_of(process.command.split_whitespace().next().unwrap_or(""))
}

fn asks_pgrep(selection: &Selection, system: System) -> Vec<String> {
    let takes_or_leaves_ancestors = match (system, selection.leaves_out_ancestors) {
        (System::Linux, true) => Some("-A"),
        (System::MacOs, false) => Some(TAKES_IN_ANCESTORS_ON_MACOS),
        _ => None,
    };
    let flags = [
        (selection.full, "-f"),
        (selection.ignores_case, "-i"),
        (selection.exact, "-x"),
        (selection.newest, "-n"),
        (selection.oldest, "-o"),
        (selection.inverts, "-v"),
    ];
    let flags = flags.iter().filter(|(given, _)| *given);
    let mut words: Vec<String> = flags
        .map(|(_, flag)| *flag)
        .chain(takes_or_leaves_ancestors)
        .map(str::to_owned)
        .collect();
    words.extend(selection.narrowed_by.iter().cloned());
    if !selection.patterns.is_empty() {
        words.push(String::from("--"));
        words.extend(selection.patterns.iter().cloned());
    }
    words
}

struct Look<'a> {
    session: &'a Session,
    machine: &'a dyn Machine,
    running: BTreeMap<u32, ListedProcess>,
    asks_for_this_call: BTreeSet<u32>,
    under_the_app: BTreeSet<u32>,
}

#[derive(Default)]
struct Hit {
    processes: BTreeSet<u32>,
    own_shell: bool,
}

impl<'a> Look<'a> {
    fn new(session: &'a Session, machine: &'a dyn Machine) -> anyhow::Result<Look<'a>> {
        let mut look = Look {
            session,
            machine,
            running: machine
                .processes()?
                .into_iter()
                .filter(|listed| !listed.ended)
                .map(|listed| (listed.process.pid, listed))
                .collect(),
            asks_for_this_call: BTreeSet::from([session.asker]),
            under_the_app: BTreeSet::new(),
        };
        let above = look.above(session.app.unwrap_or(session.asker));
        look.under_the_app = above.into_iter().collect();
        if let Some(app) = session.app {
            let between = look.above(session.asker).into_iter();
            let between: Vec<u32> = between
                .take_while(|id| *id != app && !look.under_the_app.contains(id))
                .collect();
            look.asks_for_this_call.extend(between);
        }
        Ok(look)
    }

    fn above(&self, process: u32) -> Vec<u32> {
        let mut above = Vec::new();
        let mut at = process;
        while let Some(listed) = self.running.get(&at)
            && listed.parent != 0
            && !above.contains(&listed.parent)
        {
            at = listed.parent;
            above.push(at);
        }
        above
    }

    fn hit_by(&self, target: &Target) -> anyhow::Result<Hit> {
        let mut hit = match target {
            Target::Process(id) => Hit {
                processes: BTreeSet::from([*id]),
                own_shell: false,
            },
            Target::Group(group) => Hit {
                processes: self.in_groups(&BTreeSet::from([*group])),
                own_shell: false,
            },
            Target::OwnShell => Hit {
                processes: BTreeSet::new(),
                own_shell: true,
            },
            Target::Every => Hit {
                processes: self.running.keys().copied().collect(),
                own_shell: true,
            },
            Target::Selected(selection) => self.selected(selection)?,
        };
        hit.processes
            .retain(|id| self.running.contains_key(id) && !self.asks_for_this_call.contains(id));
        Ok(hit)
    }

    fn in_groups(&self, groups: &BTreeSet<u32>) -> BTreeSet<u32> {
        let is_in = |listed: &&ListedProcess| listed.group.is_some_and(|id| groups.contains(&id));
        let running = self.running.values().filter(is_in);
        running.map(|listed| listed.process.pid).collect()
    }

    fn selected(&self, selection: &Selection) -> anyhow::Result<Hit> {
        let words = asks_pgrep(selection, self.session.system);
        let mut processes = self.machine.selected(&words)?;
        processes.retain(|id| {
            let has_another_name = |full: &String| {
                self.running.get(id).is_some_and(|listed| {
                    let name = program_of(listed);
                    let cut = |name| as_the_system_keeps_it(name, self.session.system);
                    cut(name) == cut(full) && name != full
                })
            };
            !selection.cut_names.iter().any(has_another_name)
        });
        processes.retain(|id| !self.asks_for_this_call.contains(id));
        let own_shell = self.hits_the_shell_of_this_call(selection)?
            && (!selection.oldest || selection.inverts || processes.is_empty());
        if own_shell && selection.newest && !selection.inverts {
            processes.clear();
        }
        if selection.whole_groups {
            let of = |id: &u32| self.running.get(id).and_then(|listed| listed.group);
            let groups = processes.iter().filter_map(of).collect();
            processes.extend(self.in_groups(&groups));
        }
        Ok(Hit {
            processes,
            own_shell,
        })
    }

    fn hits_the_shell_of_this_call(&self, selection: &Selection) -> anyhow::Result<bool> {
        let Session {
            shell,
            command,
            system,
            ..
        } = self.session;
        if selection.leaves_out_ancestors {
            let lists_what_it_leaves_out = *system == System::MacOs && selection.inverts;
            return Ok(lists_what_it_leaves_out);
        }
        let command_line = format!("{shell} -c eval '{command}'");
        let is_chosen = matches(selection, name_of(shell), &command_line)
            && (selection.narrowed_by.is_empty() || self.is_narrowed_to_this_call(selection)?);
        Ok(is_chosen != selection.inverts)
    }

    fn is_narrowed_to_this_call(&self, selection: &Selection) -> anyhow::Result<bool> {
        let takes_in_ancestors =
            (self.session.system == System::MacOs).then(|| TAKES_IN_ANCESTORS_ON_MACOS.to_owned());
        let words: Vec<String> = takes_in_ancestors
            .into_iter()
            .chain(selection.narrowed_by.iter().cloned())
            .collect();
        let alike = self.machine.selected(&words)?;
        Ok(!alike.is_disjoint(&self.asks_for_this_call))
    }

    fn is_below_the_app(&self, process: u32) -> bool {
        self.session
            .app
            .is_some_and(|app| self.above(process).contains(&app))
    }

    fn is_of_another_session(&self, process: u32) -> bool {
        !self.is_below_the_app(process)
            && std::iter::once(process)
                .chain(self.above(process))
                .take_while(|id| !self.under_the_app.contains(id))
                .filter_map(|id| self.running.get(&id))
                .any(|listed| Some(program_of(listed)) == self.session.app_program)
    }

    fn is_of_this_session(&self, process: u32, folder: Option<&Path>) -> bool {
        self.is_below_the_app(process) || self.is_in_this_checkout(folder)
    }

    fn is_in_this_checkout(&self, folder: Option<&Path>) -> bool {
        folder
            .and_then(checkout_around)
            .is_some_and(|top| self.session.checkouts.contains(&top))
    }

    fn stops(&self, job: &JobName, folder: Option<&Path>) -> Option<String> {
        let id = job
            .as_str()
            .strip_prefix(self.session.job_prefix.as_deref()?)?;
        let id: u64 = id.parse().ok()?;
        self.is_in_this_checkout(folder).then(|| {
            let words = [&self.session.factory, "job", "stop", &id.to_string()];
            shell_join(&words.map(str::to_owned))
        })
    }

    fn is_not_to_be_killed(
        &self,
        process: u32,
        folder: Option<&Path>,
        own_service: Option<&JobName>,
    ) -> Option<NotToBeKilled> {
        if Some(process) == self.session.app {
            return Some(NotToBeKilled::TheApp);
        }
        if self.under_the_app.contains(&process) {
            return Some(NotToBeKilled::AnAncestorOfTheApp);
        }
        let job = self.machine.service_of(process);
        if let Some(job) =
            job.filter(|job| job.as_str().starts_with(JOB_PREFIX) && Some(job) != own_service)
        {
            return Some(NotToBeKilled::AJob {
                stop: self.stops(&job, folder),
                name: job.to_string(),
            });
        }
        if self.is_of_another_session(process) {
            return Some(NotToBeKilled::OfAnotherSession);
        }
        let is_elsewhere = folder
            .and_then(checkout_around)
            .is_some_and(|top| !self.session.checkouts.contains(&top));
        is_elsewhere.then_some(NotToBeKilled::InAnotherCheckout)
    }

    fn named(&self, process: u32, folder: Option<&Path>) -> String {
        let command = self
            .running
            .get(&process)
            .map_or("", |listed| listed.command.as_str());
        let folder = folder.map_or_else(
            || String::from("a folder that cannot be read"),
            |folder| folder.display().to_string(),
        );
        format!("{process} `{}` in {folder}", one_line(command))
    }
}

pub fn judged(
    kills: &[Kill],
    session: &Session,
    machine: &dyn Machine,
) -> anyhow::Result<Option<Found>> {
    let look = Look::new(session, machine)?;
    let mut hits = Vec::new();
    for kill in kills {
        let mut all = Hit::default();
        for target in &kill.targets {
            let hit = look.hit_by(target)?;
            all.processes.extend(hit.processes);
            all.own_shell |= hit.own_shell;
        }
        hits.push((kill, all));
    }
    let every: BTreeSet<u32> = hits
        .iter()
        .flat_map(|(_, hit)| hit.processes.iter().copied())
        .collect();
    let folders = machine.folders(&every);
    let folder = |id: u32| folders.get(&id).map(PathBuf::as_path);
    let own_service = machine.service_of(session.asker);
    let mut spared: Vec<(NotToBeKilled, u32)> = every
        .iter()
        .filter_map(|id| {
            let why = look.is_not_to_be_killed(*id, folder(*id), own_service.as_ref())?;
            Some((why, *id))
        })
        .collect();
    spared.sort();
    let hits_the_shell = hits.iter().any(|(_, hit)| hit.own_shell);
    if spared.is_empty() && !hits_the_shell {
        return Ok(None);
    }

    let is_spared = |id: &u32| spared.iter().any(|(_, spared)| spared == id);
    let (own, others): (Vec<u32>, Vec<u32>) = every
        .iter()
        .copied()
        .filter(|id| !is_spared(id))
        .partition(|id| look.is_of_this_session(*id, folder(*id)));
    let mut named = Vec::new();
    if hits_the_shell {
        named.push(format!(
            "the shell that will run this call, which has no id yet, `{}` in {}",
            one_line(&session.command),
            session.folder.display()
        ));
    }
    let not_its = spared.iter().map(|(why, id)| (why.in_words(), *id));
    let not_known = others
        .iter()
        .map(|id| (String::from("in no checkout of this session's"), *id));
    let its = own
        .iter()
        .map(|id| (String::from("this session's own"), *id));
    named.extend(
        not_its
            .chain(its)
            .chain(not_known)
            .map(|(what, id)| format!("{}: {what}", look.named(id, folder(id)))),
    );
    let more = named.len().saturating_sub(NAMED_AT_MOST);
    named.truncate(NAMED_AT_MOST);
    if more > 0 {
        named.push(format!("and {more} more"));
    }

    let mut instead = Vec::new();
    for (kill, hit) in &hits {
        let ids: Vec<String> = own
            .iter()
            .filter(|id| hit.processes.contains(id))
            .map(u32::to_string)
            .collect();
        if !ids.is_empty() {
            let signal = kill.signal.as_ref();
            let signal = signal.map_or_else(String::new, |signal| format!("-{signal} "));
            instead.push(format!(
                "To kill this session's own, run: kill {signal}{}",
                ids.join(" ")
            ));
        }
    }
    let stops: BTreeSet<String> = spared
        .iter()
        .filter_map(|(why, _)| match why {
            NotToBeKilled::AJob { stop, .. } => stop
                .as_ref()
                .map(|stop| format!("To stop the job, if it is yours, run: {stop}")),
            _ => None,
        })
        .collect();
    instead.extend(stops);
    if instead.is_empty() {
        instead.push(String::from(
            "It matches no process of this session's own now, so there is nothing for it to kill.",
        ));
    }
    let can_leave_out_its_shell = spared.is_empty()
        && kills.iter().flat_map(|kill| &kill.targets).any(
            |target| matches!(target, Target::Selected(selection) if selection.can_leave_out_ancestors),
        );
    if can_leave_out_its_shell {
        instead.push(String::from(LEAVE_THE_SHELL_OUT));
    }
    Ok(Some(refusal(
        format!(
            "This would kill what is not this session's to kill. It hits:\n- {}\n",
            named.join("\n- ")
        ),
        instead.join("\n"),
    )))
}

fn refusal(reason: String, instead: String) -> Found {
    Found {
        answer: Answer::Refuse,
        advice: Advice { reason, instead },
    }
}

pub fn judged_over_ssh(there: &OnAnotherMachine) -> Option<Found> {
    let command_line = format!("{USUAL_SHELL} -c {}", there.command);
    let hits_its_shell = there.kill.targets.iter().any(|target| match target {
        Target::Selected(selection) => {
            let is_chosen = if matches(selection, name_of(USUAL_SHELL), &command_line) {
                !selection.inverts && selection.narrowed_by.is_empty()
            } else {
                selection.inverts
            };
            is_chosen && !selection.oldest && !selection.leaves_out_ancestors
        }
        Target::OwnShell | Target::Every => true,
        Target::Process(_) | Target::Group(_) => false,
    });
    hits_its_shell.then(|| {
        refusal(
            format!(
                "On the other machine this would also kill the shell that ssh starts there, `{}`, before it is done.",
                one_line(&there.command)
            ),
            format!(
                "List the matches there with pgrep -af first, then kill the ones you mean by id over ssh. {LEAVE_THE_SHELL_OUT}"
            ),
        )
    })
}
