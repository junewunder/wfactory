use std::path::{Path, PathBuf};

use super::through::{self, EVAL, ExitOfTheWrapper};
use super::{Joint, Part, Parts, Pipeline, Ran, Scope, Simple, Variables, parts};

const MOVES_THE_SHELL: [&str; 3] = ["cd", "pushd", "popd"];

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RanIn {
    pub ran: Ran,
    pub folder: Option<PathBuf>,
    pub place: Place,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Place {
    ThisMachine,
    OtherMachine(String),
    Container(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reading {
    pub ran: Vec<RanIn>,
    pub unread: Vec<Unread>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Unread {
    pub text: String,
    pub because: WhyUnread,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WhyUnread {
    SomethingIsLeftOpen,
    ItsProgramIsKnownOnlyWhenItRuns,
    ScriptsAreNestedTooDeep,
}

pub(super) type IsThere = fn(&Path) -> bool;

pub(super) fn is_named_plainly(folder: &Path) -> bool {
    folder.components().all(|part| {
        let name = part.as_os_str().to_string_lossy();
        !name.starts_with('-') && !name.contains(['$', '`', '*', '?'])
    })
}

pub(super) struct Found {
    pub(super) ran_in: RanIn,
    pub(super) itself_in_step: Option<usize>,
    pub(super) exit: ExitOfTheWrapper,
}

pub(super) struct Step<'a> {
    commands: &'a [Simple],
    subshells: &'a [usize],
    can_move_the_shell: bool,
}

impl<'a> Step<'a> {
    pub(super) fn of(part: &'a Part) -> Step<'a> {
        Step {
            commands: &part.pipeline.commands,
            subshells: &part.subshells,
            can_move_the_shell: !part.piped && part.then != Joint::Background,
        }
    }
}

pub fn everything_ran(pipelines: &[Pipeline], variables: Variables) -> Vec<Ran> {
    let steps = pipelines.iter().map(|pipeline| Step {
        commands: &pipeline.commands,
        subshells: &[],
        can_move_the_shell: false,
    });
    ran_in_steps(steps, Scope::from(variables), None, Path::is_dir)
        .into_iter()
        .map(|found| found.ran_in.ran)
        .collect()
}

pub fn everything_ran_from(command: &str, folder: &Path) -> Vec<RanIn> {
    let mut ran = read_command(command, folder).ran;
    ran.retain(|found| found.place == Place::ThisMachine);
    ran
}

pub fn read_command(command: &str, folder: &Path) -> Reading {
    let mut walked = Walked::default();
    Walk::here(Path::is_dir).text(
        command,
        Scope::default(),
        Some(folder.to_path_buf()),
        &mut walked,
    );
    Reading {
        ran: walked.found.into_iter().map(|found| found.ran_in).collect(),
        unread: walked.unread,
    }
}

pub(super) fn ran_in_steps<'a>(
    steps: impl Iterator<Item = Step<'a>>,
    scope: Scope,
    folder: Option<PathBuf>,
    is_there: IsThere,
) -> Vec<Found> {
    let mut walked = Walked::default();
    Walk::here(is_there).steps(steps, scope, folder, &mut walked);
    walked
        .found
        .retain(|found| found.ran_in.place == Place::ThisMachine);
    walked.found
}

#[derive(Default)]
struct Walked {
    found: Vec<Found>,
    unread: Vec<Unread>,
}

impl Walked {
    fn cannot_read(&mut self, text: &str, because: WhyUnread) {
        let unread = Unread {
            text: text.to_owned(),
            because,
        };
        if !self.unread.contains(&unread) {
            self.unread.push(unread);
        }
    }
}

struct Walk {
    place: Place,
    is_there: IsThere,
    substituted_before: Vec<String>,
}

impl Walk {
    fn here(is_there: IsThere) -> Walk {
        Walk {
            place: Place::ThisMachine,
            is_there,
            substituted_before: Vec::new(),
        }
    }

    fn of_what_is_given_to(&self, simple: &Simple) -> Walk {
        Walk {
            place: self.place.clone(),
            is_there: self.is_there,
            substituted_before: substitutions(simple).cloned().collect(),
        }
    }

    fn text(&self, text: &str, scope: Scope, folder: Option<PathBuf>, walked: &mut Walked) {
        self.parts(text, &parts(text), scope, folder, walked);
    }

    fn parts(
        &self,
        text: &str,
        read: &Parts,
        scope: Scope,
        folder: Option<PathBuf>,
        walked: &mut Walked,
    ) {
        if read.is_cut_off {
            walked.cannot_read(text, WhyUnread::SomethingIsLeftOpen);
        }
        let before = walked.found.len();
        self.steps(read.parts.iter().map(Step::of), scope, folder, walked);
        for deeper in &mut walked.found[before..] {
            deeper.itself_in_step = None;
        }
    }

    fn steps<'a>(
        &self,
        steps: impl Iterator<Item = Step<'a>>,
        mut scope: Scope,
        mut folder: Option<PathBuf>,
        walked: &mut Walked,
    ) {
        let mut open: &[usize] = &[];
        let mut folders_outside: Vec<Option<PathBuf>> = Vec::new();
        for (nth, step) in steps.enumerate() {
            let still_open = open
                .iter()
                .zip(step.subshells)
                .take_while(|(before, now)| before == now)
                .count();
            if let Some(outside) = folders_outside.drain(still_open..).next() {
                folder = outside;
            }
            folders_outside.resize(step.subshells.len(), folder.clone());
            open = step.subshells;
            for simple in step.commands {
                scope.enter(simple);
                let next = self.simple(simple, nth, &scope, folder.as_deref(), walked);
                if step.can_move_the_shell {
                    folder = next;
                }
                scope.follow(simple);
            }
        }
    }

    fn simple(
        &self,
        simple: &Simple,
        nth: usize,
        scope: &Scope,
        folder: Option<&Path>,
        walked: &mut Walked,
    ) -> Option<PathBuf> {
        let folder_before = || folder.map(Path::to_path_buf);
        let read = scope.read(simple);
        let its_folder = folder_before().filter(|_| !read.runs_in_another_folder);
        if let Some(ran) = &read.ran {
            if is_known_only_when_it_runs(&read.typed, &ran.program) {
                let words: Vec<&str> = std::iter::once(&read.typed)
                    .chain(&ran.args)
                    .map(String::as_str)
                    .collect();
                walked.cannot_read(&words.join(" "), WhyUnread::ItsProgramIsKnownOnlyWhenItRuns);
            }
            walked.found.push(Found {
                ran_in: RanIn {
                    ran: ran.clone(),
                    folder: its_folder.clone(),
                    place: self.place.clone(),
                },
                itself_in_step: Some(nth),
                exit: read.exit,
            });
        }
        for substitution in substitutions(simple) {
            if !self.substituted_before.contains(substitution) {
                self.text(substitution, scope.inside(), folder_before(), walked);
            }
        }
        let Some(ran) = read.ran else {
            return folder_before();
        };
        let (found_before, unread_before) = (walked.found.len(), walked.unread.len());
        self.held_by(simple, &ran, scope, its_folder, walked);
        if ran.program == EVAL {
            let may_have_moved = walked.unread.len() > unread_before
                || walked.found[found_before..]
                    .iter()
                    .any(|found| MOVES_THE_SHELL.contains(&found.ran_in.ran.program.as_str()));
            return folder_before().filter(|_| !may_have_moved);
        }
        self.leaves_the_shell_in(&ran, folder)
    }

    fn held_by(
        &self,
        simple: &Simple,
        ran: &Ran,
        scope: &Scope,
        folder: Option<PathBuf>,
        walked: &mut Walked,
    ) {
        let script = through::script_held_by(ran, simple.heredoc.as_ref());
        let elsewhere = through::run_elsewhere_by(ran);
        if (script.is_some() || elsewhere.is_some()) && scope.is_too_deep() {
            let words: Vec<&str> = std::iter::once(&ran.program)
                .chain(&ran.args)
                .map(String::as_str)
                .collect();
            walked.cannot_read(&words.join(" "), WhyUnread::ScriptsAreNestedTooDeep);
            return;
        }
        let inside = self.of_what_is_given_to(simple);
        if let Some(held) = script {
            let folder = folder.filter(|_| !held.runs_in_another_folder);
            inside.text(&held.script, scope.given_to(simple), folder, walked);
        }
        if let Some(elsewhere) = elsewhere {
            let mut text = elsewhere.script;
            let mut heredoc = simple
                .heredoc
                .clone()
                .filter(|_| elsewhere.reads_the_heredoc);
            if text.trim().is_empty() {
                text = match elsewhere.place {
                    Place::OtherMachine(_) => heredoc.take().unwrap_or_default(),
                    _ => return,
                };
            }
            let mut read = parts(&text);
            let first = read
                .parts
                .first_mut()
                .and_then(|part| part.pipeline.commands.first_mut());
            if let Some(first) = first
                && first.heredoc.is_none()
            {
                first.heredoc = heredoc;
            }
            let there = Walk {
                place: elsewhere.place,
                is_there: is_named_plainly,
                ..inside
            };
            there.parts(&text, &read, scope.elsewhere(), elsewhere.folder, walked);
        }
    }

    fn home(&self) -> Option<PathBuf> {
        match self.place {
            Place::ThisMachine => std::env::home_dir(),
            Place::OtherMachine(_) => Some(PathBuf::new()),
            Place::Container(_) => None,
        }
    }

    fn leaves_the_shell_in(&self, ran: &Ran, folder: Option<&Path>) -> Option<PathBuf> {
        if !MOVES_THE_SHELL.contains(&ran.program.as_str()) {
            return folder.map(Path::to_path_buf);
        }
        let target = ran.directory_named().map(String::as_str);
        let there = match (ran.program.as_str(), target) {
            ("cd", None) => self.home()?,
            (_, None) | ("popd", _) => return None,
            (_, Some(target)) => match target.strip_prefix('~') {
                Some("") => self.home()?,
                Some(rest) => self.home()?.join(rest.strip_prefix('/')?),
                None if Path::new(target).is_absolute() => PathBuf::from(target),
                None => folder?.join(target),
            },
        };
        (self.is_there)(&there).then_some(there)
    }
}

fn substitutions(simple: &Simple) -> impl Iterator<Item = &String> {
    simple.words.iter().flat_map(|word| &word.substitutions)
}

fn is_known_only_when_it_runs(typed: &str, program: &str) -> bool {
    let ends_a_substitution = typed.contains("$(") && program.ends_with(')');
    ends_a_substitution || program.contains(['$', '`']) || program.contains("{}")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{WhyUnread, everything_ran_from, read_command};

    fn unread(command: &str) -> Vec<WhyUnread> {
        read_command(command, Path::new("/"))
            .unread
            .into_iter()
            .map(|part| part.because)
            .collect()
    }

    #[test]
    fn what_cannot_be_read_is_told_apart_from_finding_nothing() {
        for read in [
            "",
            "# rm a",
            "A=1",
            "[[ -n a ]]",
            "x=ls; eval \"$x\"",
            "$HOME/bin/tool a",
            "echo \"$x\"",
        ] {
            assert_eq!(unread(read), [], "{read}");
        }
        for open in [
            "ls 'a",
            "echo $(ls",
            "bash -c \"ls 'a\"",
            "ssh host \"ls 'a\"",
        ] {
            assert_eq!(unread(open), [WhyUnread::SomethingIsLeftOpen], "{open}");
        }
        for unknown in [
            "eval \"$x\"",
            "$x a",
            "sudo \"$x\"",
            "bash -c \"$x\"",
            "ssh host \"$x\"",
            "$(which ls) a",
            "$(which /bin/ls) a",
            "`which ls`",
            "ls | xargs -I{} {} a",
        ] {
            assert_eq!(
                unread(unknown),
                [WhyUnread::ItsProgramIsKnownOnlyWhenItRuns],
                "{unknown}"
            );
        }
    }

    #[test]
    fn a_script_that_runs_itself_is_read_a_few_times_and_then_told_as_unread() {
        for command in [
            "x='eval \"$x\"'; eval \"$x\"",
            "x='bash -c \"$x\"'; bash -c \"$x\"",
        ] {
            assert_eq!(
                unread(command),
                [WhyUnread::ScriptsAreNestedTooDeep],
                "{command}"
            );
        }
    }

    #[test]
    fn what_runs_in_another_place_is_not_among_what_ran_here() {
        for command in ["ssh host git reset --hard", "docker exec box git reset"] {
            let ran = everything_ran_from(command, Path::new("/"));
            assert!(
                ran.iter().all(|found| found.ran.program != "git"),
                "{command}"
            );
        }
    }
}
