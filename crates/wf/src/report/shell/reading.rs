use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::loops::{Around, FoundLoop, Loop, OpenLoops};
use super::scope::{Input, Target};
use super::sure::{Spot, Stand, Sure};
use super::through::{self, EVAL, Elsewhere, ExitOfTheWrapper, TIMEOUT};
use super::{Joint, Part, Pipeline, Ran, Scope, Simple, Variables, parts, program_named};
use crate::first_look::WorkTree;

pub const WHERE_THE_CHECKOUT_BEGINS: &str = "$(git rev-parse --show-toplevel)";

pub(super) const MOVES_THE_SHELL: [&str; 3] = ["cd", "pushd", "popd"];

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RanIn {
    pub ran: Ran,
    pub folder: Option<PathBuf>,
    pub place: Place,
    pub redirected_into: Vec<String>,
    pub filled_in_later: Vec<String>,
    pub given_on_its_input: Option<String>,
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
    pub loops: Vec<Loop>,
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
    AnotherCommandMayReadItFirst,
}

pub(super) type IsThere = fn(&Path) -> bool;

pub fn in_the_checkout_around(folder: &Path, word: &str) -> Option<PathBuf> {
    let below = word.strip_prefix(WHERE_THE_CHECKOUT_BEGINS)?;
    if !below.is_empty() && !below.starts_with('/') {
        return None;
    }
    let mut there = WorkTree::around(folder)?.folder().to_path_buf();
    there.extend(below.split('/').filter(|name| !name.is_empty()));
    Some(there)
}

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
    pub(super) input: Input,
    pub(super) folder_is_in_doubt: bool,
    pub(super) is_sure: bool,
}

pub(super) struct Opened {
    pub(super) before_the_command: usize,
    pub(super) targets: Vec<Target>,
    pub(super) folder: Option<PathBuf>,
    pub(super) place: Place,
    pub(super) text: Option<String>,
    pub(super) filled_in_later: Vec<String>,
    pub(super) folder_is_in_doubt: bool,
    pub(super) is_only_sometimes: bool,
    pub(super) is_sure: bool,
}

struct Opening {
    scope: Scope,
    folder: Option<PathBuf>,
    before_the_command: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Step<'a> {
    pub(super) commands: &'a [Simple],
    pub(super) redirects_alone: &'a [Simple],
    pub(super) subshells: &'a [usize],
    pub(super) can_move_the_shell: bool,
    pub(super) follows: Joint,
}

impl<'a> Step<'a> {
    pub(super) fn of(part: &'a Part) -> Step<'a> {
        Step {
            commands: &part.pipeline.commands,
            redirects_alone: &part.redirects_alone,
            subshells: &part.subshells,
            can_move_the_shell: !part.piped && part.then != Joint::Background,
            follows: part.follows,
        }
    }
}

pub fn everything_ran(pipelines: &[Pipeline], variables: Variables) -> Vec<Ran> {
    ran_in_pipelines(pipelines, variables, Path::is_dir)
}

pub(crate) fn everything_ran_in_the_past(pipelines: &[Pipeline], variables: Variables) -> Vec<Ran> {
    ran_in_pipelines(pipelines, variables, was_there)
}

fn was_there(_: &Path) -> bool {
    true
}

fn ran_in_pipelines(pipelines: &[Pipeline], variables: Variables, is_there: IsThere) -> Vec<Ran> {
    let steps = pipelines.iter().map(|pipeline| Step {
        commands: &pipeline.commands,
        redirects_alone: &[],
        subshells: &[],
        can_move_the_shell: false,
        follows: Joint::Sequence,
    });
    ran_in_steps(steps, Scope::from(variables), None, is_there)
        .into_iter()
        .map(|found| found.ran_in.ran)
        .collect()
}

pub fn everything_ran_from(command: &str, folder: &Path) -> Vec<RanIn> {
    ran_here(read_command(command, folder))
}

pub(crate) fn everything_ran_in_the_past_from(command: &str, folder: &Path) -> Vec<RanIn> {
    ran_here(read_command_in_the_past(command, folder))
}

pub fn everything_ran_with_folders_as_named(command: &str, folder: &Path) -> Vec<RanIn> {
    with_folders_as_named(command, folder, Path::is_dir)
}

pub(crate) fn everything_ran_in_the_past_with_folders_as_named(
    command: &str,
    folder: &Path,
) -> Vec<RanIn> {
    with_folders_as_named(command, folder, was_there)
}

fn with_folders_as_named(command: &str, folder: &Path, is_there: IsThere) -> Vec<RanIn> {
    let walk = Walk {
        keeps_variables_in_folders: true,
        ..Walk::of_a_shell_given(command, is_there)
    };
    let mut walked = Walked::default();
    let folder = Some(folder.to_path_buf());
    walk.text(command, Scope::default(), folder, &mut walked);
    ran_here(walked.reading())
}

fn ran_here(reading: Reading) -> Vec<RanIn> {
    let mut ran = reading.ran;
    ran.retain(|found| found.place == Place::ThisMachine);
    ran
}

pub fn read_command(command: &str, folder: &Path) -> Reading {
    read_where(command, folder, Path::is_dir)
}

pub(crate) fn read_command_in_the_past(command: &str, folder: &Path) -> Reading {
    read_where(command, folder, was_there)
}

fn read_where(command: &str, folder: &Path, is_there: IsThere) -> Reading {
    walk(command, folder, is_there).reading()
}

fn walk(command: &str, folder: &Path, is_there: IsThere) -> Walked {
    walk_with(command, Scope::default(), folder, is_there)
}

pub(super) fn walk_telling_its_folder(command: &str, folder: &Path) -> Walked {
    let scope = Scope::that_tells_its_folder();
    walk_with(command, scope, folder, is_named_plainly)
}

fn walk_with(command: &str, scope: Scope, folder: &Path, is_there: IsThere) -> Walked {
    let mut walked = Walked::default();
    let folder = Some(folder.to_path_buf());
    Walk::of_a_shell_given(command, is_there).text(command, scope, folder, &mut walked);
    walked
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
pub(super) struct Walked {
    pub(super) found: Vec<Found>,
    pub(super) opened: Vec<Opened>,
    loops: Vec<FoundLoop>,
    unread: Vec<Unread>,
    input: InputLeft,
}

#[derive(Debug, Clone, Default)]
struct InputLeft {
    text: Option<String>,
    may_be_read_already: bool,
}

impl Walked {
    fn reading(self) -> Reading {
        let ran: Vec<RanIn> = self.found.into_iter().map(|found| found.ran_in).collect();
        Reading {
            loops: self
                .loops
                .into_iter()
                .map(|found| found.with_what_ran(&ran))
                .collect(),
            ran,
            unread: self.unread,
        }
    }

    fn take_a_script(&mut self) -> Option<String> {
        let InputLeft {
            text,
            may_be_read_already,
        } = std::mem::take(&mut self.input);
        let text = text.filter(|text| !text.trim().is_empty())?;
        if may_be_read_already {
            self.cannot_read(&text, WhyUnread::AnotherCommandMayReadItFirst);
            return None;
        }
        Some(text)
    }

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
    around: Around,
    is_there: IsThere,
    keeps_variables_in_folders: bool,
    substituted_before: Vec<String>,
}

impl Walk {
    fn here(is_there: IsThere) -> Walk {
        Walk {
            around: Around {
                place: Place::ThisMachine,
                shells_hold: Vec::new(),
                is_ended_by_timeout: false,
            },
            is_there,
            keeps_variables_in_folders: false,
            substituted_before: Vec::new(),
        }
    }

    fn of_a_shell_given(command: &str, is_there: IsThere) -> Walk {
        let mut walk = Walk::here(is_there);
        walk.around.shells_hold.push(command.to_owned());
        walk
    }

    fn of_what_is_given_to(&self, simple: &Simple) -> Walk {
        Walk {
            around: self.around.clone(),
            is_there: self.is_there,
            keeps_variables_in_folders: self.keeps_variables_in_folders,
            substituted_before: simple.substitutions_it_runs().cloned().collect(),
        }
    }

    fn text(&self, text: &str, scope: Scope, folder: Option<PathBuf>, walked: &mut Walked) {
        let read = parts(text);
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
        let steps: Vec<Step<'a>> = steps.collect();
        let sure = Sure::of(&steps, &scope);
        scope.doubtful.clone_from(sure.not_of());
        let mut openings: BTreeMap<Spot, Opening> = BTreeMap::new();
        let opening = |scope: Scope, folder: Option<PathBuf>, walked: &Walked| Opening {
            scope,
            folder,
            before_the_command: walked.found.len(),
        };
        let mut open_loops = OpenLoops::default();
        let mut open: &[usize] = &[];
        let mut folders_outside: Vec<Option<PathBuf>> = Vec::new();
        for (nth, step) in steps.into_iter().enumerate() {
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
            for simple in step.redirects_alone {
                scope.enter(simple);
                let stand = sure.of_redirects_alone(nth);
                scope.stands_in(folder.as_deref(), stand.folder_is_in_doubt);
                let opened = opening(scope.clone(), folder.clone(), walked);
                self.opens(simple, &opened, stand, &sure, walked);
            }
            for (at, simple) in step.commands.iter().enumerate() {
                scope.enter(simple);
                let spot = (nth, at);
                let stand = sure.of_the_command(spot);
                scope.stands_in(folder.as_deref(), stand.folder_is_in_doubt);
                if sure.opens_a_group_that_redirects(spot) {
                    let mut around_it = scope.clone();
                    around_it.stands_in(folder.as_deref(), stand.folder_is_in_doubt_around_it);
                    openings.insert(spot, opening(around_it, folder.clone(), walked));
                }
                if !simple.redirects.is_empty() {
                    let opened = stand
                        .closes_what_opened_at
                        .and_then(|opened| openings.remove(&opened))
                        .unwrap_or_else(|| opening(scope.clone(), folder.clone(), walked));
                    self.opens(simple, &opened, stand, &sure, walked);
                }
                let begins_a_pipeline = (at == 0).then_some(step.follows);
                walked.loops.extend(open_loops.reach(
                    simple,
                    begins_a_pipeline,
                    &scope,
                    &self.around,
                    walked.found.len(),
                ));
                let (found_before, opened_before) = (walked.found.len(), walked.opened.len());
                let next = self.simple(simple, nth, &scope, folder.as_deref(), walked);
                if !sure.is_sure_of(simple) {
                    for found in &mut walked.found[found_before..] {
                        found.is_sure = false;
                    }
                    for opened in &mut walked.opened[opened_before..] {
                        opened.is_sure = false;
                    }
                }
                if step.can_move_the_shell {
                    folder = next;
                }
                scope.follow(simple);
            }
        }
    }

    fn opens(
        &self,
        simple: &Simple,
        opening: &Opening,
        stand: Stand,
        sure: &Sure,
        walked: &mut Walked,
    ) {
        let scope = &opening.scope;
        let targets = scope.opened_to_write(simple);
        if targets.is_empty() {
            return;
        }
        let read = scope.read(simple);
        let text = match (read.ran, read.input) {
            (Some(ran), Input::Text(text)) if through::only_passes_its_input_on(&ran) => Some(text),
            _ => None,
        };
        walked.opened.push(Opened {
            before_the_command: opening.before_the_command,
            targets,
            folder: opening.folder.clone(),
            place: self.around.place.clone(),
            text,
            filled_in_later: scope.filled_in_later.clone(),
            folder_is_in_doubt: scope.folder_is_in_doubt,
            is_only_sometimes: stand.is_only_sometimes,
            is_sure: sure.is_sure_of(simple),
        });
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
                    place: self.around.place.clone(),
                    redirected_into: scope.redirected_into(simple),
                    filled_in_later: scope
                        .filled_in_later
                        .iter()
                        .cloned()
                        .chain(read.filled_in_later)
                        .collect(),
                    given_on_its_input: read.input.text().map(str::to_owned),
                },
                itself_in_step: Some(nth),
                exit: read.exit,
                input: read.input.clone(),
                folder_is_in_doubt: scope.folder_is_in_doubt,
                is_sure: true,
            });
        }
        for substitution in simple.substitutions_it_runs() {
            if !self.substituted_before.contains(substitution) {
                self.text(substitution, scope.inside(), folder_before(), walked);
            }
        }
        let Some(ran) = read.ran else {
            return folder_before();
        };
        let (found_before, unread_before) = (walked.found.len(), walked.unread.len());
        self.held_with_its_input(simple, &ran, scope, its_folder, read.input, walked);
        if ran.program == EVAL {
            let may_have_moved = walked.unread.len() > unread_before
                || walked.found[found_before..]
                    .iter()
                    .any(|found| MOVES_THE_SHELL.contains(&found.ran_in.ran.program.as_str()));
            return folder_before().filter(|_| !may_have_moved);
        }
        self.leaves_the_shell_in(&ran, folder)
    }

    fn held_with_its_input(
        &self,
        simple: &Simple,
        ran: &Ran,
        scope: &Scope,
        folder: Option<PathBuf>,
        input: Input,
        walked: &mut Walked,
    ) {
        let its_own = match input {
            Input::OfTheShell => {
                self.held_by(simple, ran, scope, folder, walked);
                return;
            }
            Input::OfTheShellTakenByAWrapper => {
                walked.input.may_be_read_already = true;
                InputLeft::default()
            }
            Input::Text(text) => InputLeft {
                text: Some(text),
                may_be_read_already: false,
            },
            Input::FromAPipe if walked.input.may_be_read_already => walked.input.clone(),
            Input::FromAPipe | Input::FromElsewhere => InputLeft::default(),
        };
        let of_the_shell = std::mem::replace(&mut walked.input, its_own);
        self.held_by(simple, ran, scope, folder, walked);
        walked.input = of_the_shell;
    }

    fn held_by(
        &self,
        simple: &Simple,
        ran: &Ran,
        scope: &Scope,
        folder: Option<PathBuf>,
        walked: &mut Walked,
    ) {
        let runs_its_input = through::is_a_shell_that_runs_its_input(ran);
        let input = runs_its_input.then(|| walked.take_a_script()).flatten();
        let script = through::script_held_by(ran, input.as_deref());
        let elsewhere = through::run_elsewhere_by(ran);
        if script.is_none() && elsewhere.is_none() {
            walked.input.may_be_read_already |= !through::never_reads_its_input(&ran.program);
            return;
        }
        if scope.is_too_deep() {
            let words: Vec<&str> = std::iter::once(&ran.program)
                .chain(&ran.args)
                .map(String::as_str)
                .collect();
            walked.cannot_read(&words.join(" "), WhyUnread::ScriptsAreNestedTooDeep);
            return;
        }
        let mut inside = self.of_what_is_given_to(simple);
        inside.around.is_ended_by_timeout |= scope
            .words_from_the_first_wrapper_to_the_program(simple)
            .iter()
            .any(|word| program_named(word) == TIMEOUT);
        if let Some(held) = script {
            if !runs_its_input {
                inside.around.shells_hold.push(held.script.clone());
            }
            let folder = folder.filter(|_| !held.runs_in_another_folder);
            inside.text(&held.script, scope.given_to(simple), folder, walked);
        }
        if let Some(elsewhere) = elsewhere {
            inside.elsewhere(elsewhere, scope, walked);
        }
    }

    fn elsewhere(self, elsewhere: Elsewhere, scope: &Scope, walked: &mut Walked) {
        if !elsewhere.is_given_the_input {
            let of_the_shell = std::mem::take(&mut walked.input);
            let given_nothing = Elsewhere {
                is_given_the_input: true,
                ..elsewhere
            };
            self.elsewhere(given_nothing, scope, walked);
            walked.input = of_the_shell;
            return;
        }
        let mut script = elsewhere.script;
        let mut shells_hold = vec![script.clone()];
        if script.trim().is_empty() {
            shells_hold.clear();
            if matches!(elsewhere.place, Place::Container(_)) {
                walked.input.may_be_read_already = true;
            }
            script = walked.take_a_script().unwrap_or_default();
        }
        let there = Walk {
            around: Around {
                place: elsewhere.place,
                shells_hold,
                is_ended_by_timeout: false,
            },
            is_there: is_named_plainly,
            ..self
        };
        there.text(&script, scope.elsewhere(), elsewhere.folder, walked);
    }

    fn home(&self) -> Option<PathBuf> {
        match self.around.place {
            Place::ThisMachine => std::env::home_dir(),
            Place::OtherMachine(_) => Some(PathBuf::new()),
            Place::Container(_) => None,
        }
    }

    fn in_its_checkout(&self, target: &str, folder: Option<&Path>) -> Option<PathBuf> {
        let folder = folder.filter(|folder| {
            self.around.place == Place::ThisMachine && !names_a_variable(folder)
        })?;
        in_the_checkout_around(folder, target)
    }

    fn leaves_the_shell_in(&self, ran: &Ran, folder: Option<&Path>) -> Option<PathBuf> {
        if !MOVES_THE_SHELL.contains(&ran.program.as_str()) {
            return folder.map(Path::to_path_buf);
        }
        let target = ran.directory_named().map(String::as_str);
        let there = match (ran.program.as_str(), target) {
            ("cd", None) => self.home()?,
            (_, None) | ("popd", _) => return None,
            (_, Some(target)) => match (self.in_its_checkout(target, folder), target) {
                (Some(there), _) => there,
                (None, "~") => self.home()?,
                (None, target) => match target.strip_prefix('~') {
                    Some(rest) => self.home()?.join(rest.strip_prefix('/')?),
                    None if Path::new(target).is_absolute()
                        || (self.keeps_variables_in_folders && target.starts_with('$')) =>
                    {
                        PathBuf::from(target)
                    }
                    None => folder?.join(target),
                },
            },
        };
        let is_named_by_a_variable = self.keeps_variables_in_folders && names_a_variable(&there);
        (is_named_by_a_variable || (self.is_there)(&there)).then_some(there)
    }
}

fn names_a_variable(folder: &Path) -> bool {
    folder.to_string_lossy().contains('$') && !folder.is_dir()
}

fn is_known_only_when_it_runs(typed: &str, program: &str) -> bool {
    let ends_a_substitution = typed.contains("$(") && program.ends_with(')');
    ends_a_substitution || program.contains(['$', '`']) || program.contains("{}")
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        WhyUnread, everything_ran_from, everything_ran_with_folders_as_named, read_command,
    };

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
    fn a_script_on_the_input_goes_to_the_first_shell_that_reads_it_or_is_told_as_unread() {
        let ran_and_unread = |command: &str| {
            let reading = read_command(command, Path::new("/"));
            let ran = reading.ran.iter().any(|found| found.ran.program == "git");
            (ran, unread(command))
        };
        for read in [
            "bash -c 'cd a && bash -s'",
            "ssh host 'ssh other bash'",
            "ssh host 'echo a | grep a; bash -s'",
            "ssh host 'cat < a; bash -s'",
            "ssh host 'ls | xargs rm; bash -s'",
            "ssh host 'echo $(bash -s)'",
        ] {
            for given in ["<<< 'git reset'", "<<'EOF'\ngit reset\nEOF"] {
                let command = format!("{read} {given}");
                assert_eq!(ran_and_unread(&command), (true, vec![]), "{command}");
            }
        }
        for not_told in [
            "ssh host 'cat | bash'",
            "ssh host 'xargs rm; bash -s'",
            "ssh host './a; bash -s'",
        ] {
            let command = format!("{not_told} <<< 'git reset'");
            let expected = (false, vec![WhyUnread::AnotherCommandMayReadItFirst]);
            assert_eq!(ran_and_unread(&command), expected, "{command}");
        }
        for never_run in [
            "ssh host 'echo ls | bash'",
            "ssh host 'bash -s; ls' <<< 'ls'; cat",
            "bash a.sh",
            "ssh host 'bash a.sh'",
            "xargs -I% bash",
            "systemd-run -H host bash",
        ] {
            let command = format!("{never_run} <<< 'git reset'");
            assert_eq!(ran_and_unread(&command), (false, vec![]), "{command}");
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
    fn the_folder_a_checkout_begins_in_is_known_from_any_folder_below_it() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(top.join("a/b")).unwrap();
        std::fs::create_dir(top.join(".git")).unwrap();
        for (command, folder) in [
            (
                "cd \"$(git rev-parse --show-toplevel)\" && here",
                top.clone(),
            ),
            (
                "cd $(git rev-parse --show-toplevel)/a && here",
                top.join("a"),
            ),
            (
                "top=$(git rev-parse --show-toplevel); cd \"$top\"; here",
                top.clone(),
            ),
        ] {
            let ran = everything_ran_from(command, &top.join("a/b"));
            let here = ran.iter().find(|found| found.ran.program == "here");
            assert_eq!(here.unwrap().folder.as_ref(), Some(&folder), "{command}");
        }
    }

    #[test]
    fn a_folder_that_a_variable_names_is_told_as_named_only_where_it_is_asked_for() {
        for (command, known, as_named) in [
            ("cd $A && here", None, Some("$A")),
            (
                "cd \"${A}/b\" && cd ../c && here",
                None,
                Some("${A}/b/../c"),
            ),
            ("cd /usr/$A; here", None, Some("/usr/$A")),
            ("cd $A; cd /usr; here", Some("/usr"), Some("/usr")),
            ("(cd $A; ls); here", Some("/"), Some("/")),
            ("A=/usr; cd $A; here", Some("/usr"), Some("/usr")),
            ("cd /there-is-no-such-folder; here", None, None),
        ] {
            let folder = |ran: Vec<super::RanIn>| {
                let here = ran.into_iter().find(|found| found.ran.program == "here");
                here.unwrap().folder
            };
            let top = Path::new("/");
            let told = folder(everything_ran_from(command, top));
            assert_eq!(told.as_deref(), known.map(Path::new), "{command}");
            let told = folder(everything_ran_with_folders_as_named(command, top));
            assert_eq!(told.as_deref(), as_named.map(Path::new), "{command}");
        }
    }

    #[test]
    fn a_command_is_told_with_the_files_its_output_goes_into() {
        for (command, files) in [
            ("git show a:b > b", vec!["b"]),
            ("f=b; ls >> $f 2>&1", vec!["b"]),
            ("make &> a 2> \"$b\"", vec!["a", "$b"]),
            ("cat < a 2>&1", vec![]),
        ] {
            let ran = everything_ran_from(command, Path::new("/"));
            assert_eq!(ran[0].redirected_into, files, "{command}");
        }
    }

    #[test]
    fn a_command_is_told_with_the_text_it_is_given_on_its_input() {
        for (command, text) in [
            ("tool -F - <<'EOF'\na\nb\nEOF", Some("a\nb\n")),
            ("x=a; tool <<< \"$x\"", Some("a")),
            ("echo a | tool", None),
            ("tool < a", None),
        ] {
            let ran = everything_ran_from(command, Path::new("/"));
            let tool = ran.iter().find(|found| found.ran.program == "tool");
            let given = tool.unwrap().given_on_its_input.as_deref();
            assert_eq!(
                given.map(str::trim_end),
                text.map(str::trim_end),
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
