use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::files_run::{
    DEEPEST_FILE_READ, FileNamed, FileRun, FilesRun, MOST_FILES_IN_A_CALL, NotRead, ScriptRun,
    TextWritten, UpTo, as_a_script, first_lines, with_commands_whole,
};
use super::loops::{Around, FoundLoop, Loop, OpenLoops};
use super::printed::whose_output_it_runs;
use super::scope::{Input, Target};
use super::sure::{Spot, Stand, Sure};
use super::through::{self, EVAL, Elsewhere, ExitOfTheWrapper, TIMEOUT};
use super::written::{HOME, WHERE_THE_CALL_STARTS};
use super::{Joint, Part, Pipeline, Ran, Scope, Simple, Variables, parts, program_named};
use crate::first_look::WorkTree;

pub const WHERE_THE_CHECKOUT_BEGINS: &str = "$(git rev-parse --show-toplevel)";

const WRITES_ITS_INPUT: &str = "tee";
const APPENDS: [&str; 2] = ["-a", "--append"];
pub(super) const MOVES_THE_SHELL: [&str; 3] = ["cd", "pushd", "popd"];

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RanIn {
    pub ran: Ran,
    pub program_as_typed: String,
    pub is_run_by_sudo: bool,
    pub folder: Option<PathBuf>,
    before_cd: Option<Arc<Folder>>,
    pub place: Place,
    pub redirected_into: Vec<String>,
    pub opened_for_writing: Vec<OutputFile>,
    pub filled_in_later: Vec<String>,
    pub fed_by: Vec<RanIn>,
    pub has_unresolved_expansions: bool,
    pub given_on_its_input: Option<String>,
    pub is_fed_by_a_pipe: bool,
    pub substitutes: Vec<String>,
    pub within_substitutions: Vec<String>,
    pub runs_output_of: Vec<Ran>,
    pub variables: Variables,
    pub shell_script_is_read_whole: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Folder {
    named: PathBuf,
    before_cd: Option<Arc<Folder>>,
}

impl Folder {
    fn at(named: PathBuf) -> Self {
        Self {
            named,
            before_cd: None,
        }
    }
}

impl std::ops::Deref for Folder {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.named
    }
}

impl RanIn {
    pub fn folders_as_named(&self) -> Vec<&Path> {
        let mut folders = Vec::new();
        let mut before = self.before_cd.as_deref();
        while let Some(folder) = before {
            folders.push(folder.named.as_path());
            before = folder.before_cd.as_deref();
        }
        folders.reverse();
        folders.extend(self.folder.as_deref());
        folders
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutputFile {
    pub file: PathBuf,
    pub appends: bool,
    pub takes_this_commands_output: bool,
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
    ScriptComesFromAPipe,
}

pub(crate) type IsThere = fn(&Path) -> bool;

pub fn in_the_checkout_around(folder: &Path, word: &str) -> Option<PathBuf> {
    let below = word.strip_prefix(WHERE_THE_CHECKOUT_BEGINS)?;
    if !below.is_empty() && !below.starts_with('/') {
        return None;
    }
    let mut there = WorkTree::around(folder)?.folder().to_path_buf();
    there.extend(below.split('/').filter(|name| !name.is_empty()));
    Some(there)
}

const THE_FOLDER_BEFORE: &str = "-";

fn each_name(folder: &Path, is_fine: impl Fn(&str) -> bool) -> bool {
    folder.components().all(|part| {
        let name = part.as_os_str().to_string_lossy();
        is_fine(&name) && !name.contains(['$', '`', '*', '?'])
    })
}

pub(super) fn is_named_plainly(folder: &Path) -> bool {
    each_name(folder, |name| !name.starts_with('-'))
}

pub(super) fn is_named_in_full(folder: &Path) -> bool {
    each_name(folder, |name| name != THE_FOLDER_BEFORE)
}

pub(super) struct Found {
    pub(super) ran_in: RanIn,
    pub(super) itself_in_step: Option<usize>,
    pub(super) exit: ExitOfTheWrapper,
    pub(super) exit_given_instead_by: Option<String>,
    pub(super) input: Input,
    pub(super) folder_is_in_doubt: bool,
    pub(super) is_sure: bool,
}

pub(super) struct Opened {
    pub(super) before_the_command: usize,
    pub(super) subshell_ends_before: Option<usize>,
    pub(super) targets: Vec<Target>,
    pub(super) folder: Option<PathBuf>,
    pub(super) place: Place,
    pub(super) text: Option<String>,
    pub(super) filled_in_later: Vec<String>,
    pub(super) folder_is_in_doubt: bool,
    pub(super) is_only_sometimes: bool,
    pub(super) is_sure: bool,
    pub(super) by_no_command: bool,
    takes_this_commands_output: bool,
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
    pub(super) input_of_piped_subshell: Option<&'a Simple>,
    pub(super) can_move_the_shell: bool,
    pub(super) background_at_depth: Option<usize>,
    pub(super) follows: Joint,
}

impl<'a> Step<'a> {
    pub(super) fn of(part: &'a Part) -> Step<'a> {
        Step {
            commands: &part.pipeline.commands,
            redirects_alone: &part.redirects_alone,
            subshells: &part.subshells,
            input_of_piped_subshell: part.input_of_piped_subshell.as_deref(),
            can_move_the_shell: !part.piped,
            background_at_depth: part.background_at_depth,
            follows: part.follows,
        }
    }
}

pub fn everything_ran(pipelines: &[Pipeline], variables: Variables) -> Vec<Ran> {
    ran_in_pipelines(pipelines, variables, Path::is_dir)
}

#[derive(Clone, Copy)]
pub(crate) struct Sight<'s> {
    pub(crate) is_there: IsThere,
    pub(crate) substitutions_before_pipeline: bool,
    pub(crate) keeps_variables_in_folders: bool,
    pub(crate) files_run: FilesRun<'s>,
    pub(crate) up_to: Option<UpTo>,
    pub(crate) call_starts_in: Option<&'s Path>,
}

impl Sight<'_> {
    pub(crate) fn of_the_call_alone() -> Self {
        Sight::with(Path::is_dir)
    }

    fn with(is_there: IsThere) -> Self {
        Sight {
            is_there,
            substitutions_before_pipeline: false,
            keeps_variables_in_folders: false,
            files_run: FilesRun::NotOpened,
            up_to: None,
            call_starts_in: None,
        }
    }

    fn on_disk(&self, file: &Path) -> PathBuf {
        match (
            self.call_starts_in,
            file.strip_prefix(WHERE_THE_CALL_STARTS),
        ) {
            (Some(folder), Ok(below)) => super::normal(&folder.join(below)),
            _ => super::normal(file),
        }
    }
}

pub(crate) struct ReadThrough {
    pub(crate) reading: Reading,
    pub(crate) scripts: Vec<ScriptRun>,
}

pub(crate) fn read_through(command: &str, folder: &Path, sight: Sight<'_>) -> ReadThrough {
    let mut walked = walk_with(command, Scope::default(), folder, sight);
    let scripts = std::mem::take(&mut walked.scripts);
    ReadThrough {
        reading: walked.reading(),
        scripts,
    }
}

pub(crate) fn was_there(_: &Path) -> bool {
    true
}

fn ran_in_pipelines(pipelines: &[Pipeline], variables: Variables, is_there: IsThere) -> Vec<Ran> {
    let steps = pipelines.iter().map(|pipeline| Step {
        commands: &pipeline.commands,
        redirects_alone: &[],
        subshells: &[],
        input_of_piped_subshell: None,
        can_move_the_shell: false,
        background_at_depth: None,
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

pub fn everything_ran_with_folders_as_named(command: &str, folder: &Path) -> Vec<RanIn> {
    with_folders_as_named(command, folder, Scope::default(), Path::is_dir)
}

pub fn everything_ran_in_the_past_with_folders_as_named(
    command: &str,
    folder: &Path,
) -> Vec<RanIn> {
    Scope::default().ran_in_the_past_with_folders_as_named(command, folder)
}

impl Scope {
    pub fn ran_in_the_past_with_folders_as_named(self, command: &str, folder: &Path) -> Vec<RanIn> {
        with_folders_as_named(command, folder, self, was_there)
    }
}

fn with_folders_as_named(
    command: &str,
    folder: &Path,
    scope: Scope,
    is_there: IsThere,
) -> Vec<RanIn> {
    let sight = Sight {
        keeps_variables_in_folders: true,
        ..Sight::with(is_there)
    };
    ran_here(walk_with(command, scope, folder, sight).reading())
}

fn in_the_past_through_what_the_call_wrote() -> Sight<'static> {
    Sight {
        keeps_variables_in_folders: true,
        files_run: FilesRun::WrittenByTheCall,
        ..Sight::with(was_there)
    }
}

pub fn everything_ran_in_the_past_through_scripts_the_call_wrote(
    command: &str,
    folder: &Path,
) -> Vec<RanIn> {
    let sight = in_the_past_through_what_the_call_wrote();
    ran_here(read_through(command, folder, sight).reading)
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct WrittenInAFile {
    pub file: PathBuf,
    pub text: Option<String>,
    pub replaces_what_was_there: bool,
}

pub fn texts_written_in_the_past(command: &str, folder: &Path) -> Vec<WrittenInAFile> {
    let sight = in_the_past_through_what_the_call_wrote();
    let walked = walk_with(command, Scope::default(), folder, sight);
    let written = walked.texts_written.into_iter();
    written
        .filter_map(|(file, written)| {
            let is_known = written.is_whole || (!written.starts_anew && !written.text.is_empty());
            Some(WrittenInAFile {
                file: file.on_disk()?.to_path_buf(),
                text: is_known.then_some(written.text),
                replaces_what_was_there: written.starts_anew,
            })
        })
        .collect()
}

pub(crate) fn ran_here(reading: Reading) -> Vec<RanIn> {
    let mut ran = reading.ran;
    ran.retain(|found| found.place == Place::ThisMachine);
    ran
}

pub fn read_command(command: &str, folder: &Path) -> Reading {
    read_through(command, folder, Sight::of_the_call_alone()).reading
}

pub(super) fn walk_telling_its_folder(command: &str, folder: &Path, sight: Sight<'_>) -> Walked {
    let sight = Sight {
        is_there: is_named_plainly,
        call_starts_in: Some(folder),
        ..sight
    };
    let scope = Scope::that_tells_its_folder();
    walk_with(command, scope, Path::new(WHERE_THE_CALL_STARTS), sight)
}

pub(super) fn walk_with(command: &str, scope: Scope, folder: &Path, sight: Sight<'_>) -> Walked {
    let mut walked = Walked::default();
    let folder = Some(Folder::at(folder.to_path_buf()));
    Walk::of_a_shell_given(command, sight).text(command, scope, folder, &mut walked);
    walked
}

pub(super) fn read_body(
    parts: &[Part],
    scope: Scope,
    folder: Option<PathBuf>,
    sight: Sight<'_>,
) -> (Reading, super::FilesWritten) {
    let mut walked = Walked::default();
    Walk::here(sight).steps(
        parts.iter().map(Step::of),
        OpenLoops::in_parts(parts),
        scope,
        folder.map(Folder::at),
        &mut walked,
    );
    let written = super::written::in_the_body(&mut walked);
    (walked.reading(), written)
}

pub(super) fn ran_in_steps<'a>(
    steps: impl Iterator<Item = Step<'a>>,
    scope: Scope,
    folder: Option<PathBuf>,
    is_there: IsThere,
) -> Vec<Found> {
    let mut walked = Walked::default();
    Walk::here(Sight::with(is_there)).steps(
        steps,
        OpenLoops::default(),
        scope,
        folder.map(Folder::at),
        &mut walked,
    );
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
    scripts: Vec<ScriptRun>,
    texts_written: BTreeMap<FileNamed, TextWritten>,
}

struct LeftIn(Option<Folder>);

#[derive(Clone, Copy)]
struct Runs<'a> {
    simple: &'a Simple,
    ran: &'a Ran,
    typed: &'a str,
    nth_found: usize,
}

#[derive(Debug, Clone, Default)]
struct InputLeft {
    source: Input,
    may_be_read_already: bool,
}

impl InputLeft {
    fn given(&self, source: Input) -> Self {
        if source == Input::FromAPipe && self.may_have_passed_text_on() {
            return self.clone();
        }
        Self {
            source,
            may_be_read_already: false,
        }
    }

    fn may_have_passed_text_on(&self) -> bool {
        self.may_be_read_already
            && self
                .source
                .text()
                .is_some_and(|text| !text.trim().is_empty())
    }
}

impl Walked {
    fn doubt_since(&mut self, found_before: usize, opened_before: usize) {
        for found in &mut self.found[found_before..] {
            found.is_sure = false;
        }
        for opened in &mut self.opened[opened_before..] {
            opened.is_sure = false;
        }
    }

    fn reading(self) -> Reading {
        let mut ran: Vec<RanIn> = self.found.into_iter().map(|found| found.ran_in).collect();
        for opened in self.opened {
            let Some(command) = ran.get_mut(opened.before_the_command) else {
                continue;
            };
            if opened.place != command.place {
                continue;
            }
            if let Some(folder) = opened.folder {
                for target in opened.targets {
                    command.opened_for_writing.push(OutputFile {
                        file: folder.join(target.word),
                        appends: target.keeps_what_was_there,
                        takes_this_commands_output: opened.takes_this_commands_output,
                    });
                }
            }
        }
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

    fn take_a_script(&mut self, runs: Runs<'_>) -> Option<String> {
        let InputLeft {
            source,
            may_be_read_already,
        } = std::mem::take(&mut self.input);
        let text = match source {
            Input::FromAPipe => {
                self.cannot_read_call(runs.typed, runs.ran, WhyUnread::ScriptComesFromAPipe);
                return None;
            }
            Input::Text(text) if !text.trim().is_empty() => text,
            _ => return None,
        };
        if may_be_read_already {
            self.cannot_read(&text, WhyUnread::AnotherCommandMayReadItFirst);
            return None;
        }
        Some(text)
    }

    fn cannot_read_call(&mut self, program: &str, ran: &Ran, because: WhyUnread) {
        let words: Vec<_> = std::iter::once(program)
            .chain(ran.args.iter().map(String::as_str))
            .collect();
        self.cannot_read(&words.join(" "), because);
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

struct Walk<'s> {
    around: Around,
    sight: Sight<'s>,
    substituted_before: Vec<String>,
    files_around: Vec<FileNamed>,
}

impl<'s> Walk<'s> {
    fn here(sight: Sight<'s>) -> Walk<'s> {
        Walk {
            around: Around {
                place: Place::ThisMachine,
                shells_hold: Vec::new(),
                is_ended_by_timeout: false,
            },
            sight,
            substituted_before: Vec::new(),
            files_around: Vec::new(),
        }
    }

    fn of_a_shell_given(command: &str, sight: Sight<'s>) -> Walk<'s> {
        let mut walk = Walk::here(sight);
        walk.around.shells_hold.push(command.to_owned());
        walk
    }

    fn of_what_is_given_to(&self, simple: &Simple) -> Walk<'s> {
        Walk {
            around: self.around.clone(),
            sight: self.sight,
            substituted_before: simple.substitutions_it_runs().cloned().collect(),
            files_around: self.files_around.clone(),
        }
    }

    fn text(
        &self,
        text: &str,
        scope: Scope,
        folder: Option<Folder>,
        walked: &mut Walked,
    ) -> Option<Folder> {
        let read = parts(text);
        if read.is_cut_off {
            walked.cannot_read(text, WhyUnread::SomethingIsLeftOpen);
        }
        let before = walked.found.len();
        let left_in = self.steps(
            read.parts.iter().map(Step::of),
            OpenLoops::in_parts(&read.parts),
            scope,
            folder,
            walked,
        );
        for deeper in &mut walked.found[before..] {
            deeper.itself_in_step = None;
        }
        left_in
    }

    fn steps<'a>(
        &self,
        steps: impl Iterator<Item = Step<'a>>,
        mut open_loops: OpenLoops<'_>,
        mut scope: Scope,
        mut folder: Option<Folder>,
        walked: &mut Walked,
    ) -> Option<Folder> {
        let steps: Vec<Step<'a>> = steps.collect();
        let sure = Sure::of(&steps, &scope);
        scope.doubtful.clone_from(sure.not_of());
        let mut openings: BTreeMap<Spot, Opening> = BTreeMap::new();
        let mut group_inputs = BTreeMap::new();
        let opening = |scope: Scope, folder: Option<&Path>, walked: &Walked| Opening {
            scope,
            folder: folder.map(Path::to_path_buf),
            before_the_command: walked.found.len(),
        };
        let mut open: &[usize] = &[];
        let mut folders_outside: Vec<Option<Folder>> = Vec::new();
        let mut outside_background = BTreeMap::new();
        let mut steps_began: Vec<usize> = Vec::new();
        for (nth, step) in steps.iter().copied().enumerate() {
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
            for &last in sure.background_chains_starting_at(nth) {
                outside_background.insert(last, (scope.clone(), folder.clone()));
            }
            for simple in step.redirects_alone {
                scope.enter(simple);
                let mut stand = sure.of_redirects_alone(nth);
                scope.stands_in(folder.as_deref(), stand.folder_is_in_doubt);
                let mut opened = opening(scope.clone(), folder.as_deref(), walked);
                if let Some((first, _)) = stand.closes_what_opened_at
                    && !simple.is_fed_by_a_pipe
                    && steps_began[first] < walked.found.len()
                {
                    opened.before_the_command = steps_began[first];
                } else {
                    stand.closes_what_opened_at = None;
                }
                self.opens(simple, &opened, stand, &sure, walked);
            }
            steps_began.push(walked.found.len());
            let mut last_began = walked.found.len();
            let mut fed_by: Vec<RanIn> = Vec::new();
            for (at, simple) in step.commands.iter().enumerate() {
                scope.enter(simple);
                let spot = (nth, at);
                let stand = sure.of_the_command(spot);
                scope.stands_in(folder.as_deref(), stand.folder_is_in_doubt);
                for &redirect in sure.redirects_of_groups_opened_at(spot) {
                    let mut around_it = scope.clone();
                    around_it.stands_in(folder.as_deref(), stand.folder_is_in_doubt_around_it);
                    openings.insert(redirect, opening(around_it, folder.as_deref(), walked));
                }
                if at == 0 && self.sight.substitutions_before_pipeline {
                    for command in step.commands {
                        let (found_before, opened_before) =
                            (walked.found.len(), walked.opened.len());
                        self.substitutions(command, &scope, folder.as_ref(), walked);
                        if !sure.is_sure_of(command) {
                            walked.doubt_since(found_before, opened_before);
                        }
                    }
                }
                if !simple.redirects.is_empty() {
                    let opened = openings
                        .remove(&spot)
                        .unwrap_or_else(|| opening(scope.clone(), folder.as_deref(), walked));
                    self.opens(simple, &opened, stand, &sure, walked);
                }
                let begins_a_pipeline = (at == 0).then_some(step.follows);
                walked.loops.extend(open_loops.reach(
                    simple,
                    begins_a_pipeline,
                    &scope,
                    &self.around,
                    (nth, walked.found.len()),
                ));
                let (found_before, opened_before) = (walked.found.len(), walked.opened.len());
                last_began = found_before;
                let group_input = stand.piped_group.map(|group| {
                    let input = group_inputs.entry(group).or_insert_with(|| {
                        let source = sure
                            .input_redirect_of_group(group)
                            .map_or(Input::FromAPipe, |redirect| scope.input_of(redirect));
                        walked.input.given(source)
                    });
                    std::mem::swap(input, &mut walked.input);
                    input
                });
                let next = self.simple(
                    simple,
                    nth,
                    stand.piped_group == Some(spot),
                    &scope,
                    folder.as_ref(),
                    walked,
                );
                if let Some(input) = group_input {
                    std::mem::swap(input, &mut walked.input);
                }
                let itself = walked.found[found_before..]
                    .iter_mut()
                    .find(|found| found.itself_in_step == Some(nth));
                if let Some(itself) = itself {
                    let around = (&steps[..nth], (step, at), &steps[nth + 1..]);
                    itself.ran_in.runs_output_of =
                        whose_output_it_runs(&itself.ran_in, simple, around, &scope);
                    let feeds_the_next = itself.ran_in.clone();
                    itself.ran_in.fed_by.clone_from(&fed_by);
                    fed_by.push(feeds_the_next);
                }
                if !sure.is_sure_of(simple) {
                    walked.doubt_since(found_before, opened_before);
                }
                if step.can_move_the_shell {
                    folder = next;
                }
                scope.follow(simple);
            }
            let last = step.commands.last().and_then(|last| scope.ran(last));
            if let Some(last) = last
                && let Some(first) = first_step_piped_into_the_last(&steps, nth, &sure)
            {
                for found in &mut walked.found[steps_began[first]..last_began] {
                    found.exit_given_instead_by = Some(last.program.clone());
                }
            }
            if let Some(depth) = step.background_at_depth
                && let Some(outside) = outside_background.remove(&nth)
            {
                (scope, folder) = outside;
                folders_outside.truncate(depth);
                open = &open[..folders_outside.len()];
            }
        }
        folders_outside.into_iter().next().unwrap_or(folder)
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
        let by_no_command = read.ran.is_none() && stand.closes_what_opened_at.is_none();
        let text = match (read.ran, read.input) {
            (Some(ran), Input::Text(text)) if through::only_passes_its_input_on(&ran) => Some(text),
            _ => None,
        };
        for target in &targets {
            let keeps = target.keeps_what_was_there;
            let folder = opening.folder.as_deref();
            self.keeps_a_text_written(&target.word, folder, text.as_deref(), keeps, walked);
        }
        walked.opened.push(Opened {
            before_the_command: opening.before_the_command,
            subshell_ends_before: (simple.words.is_empty()
                && stand.closes_what_opened_at.is_some())
            .then_some(walked.found.len()),
            targets,
            folder: opening.folder.clone(),
            place: self.around.place.clone(),
            text,
            filled_in_later: scope.filled_in_later.clone(),
            folder_is_in_doubt: scope.folder_is_in_doubt,
            is_only_sometimes: stand.is_only_sometimes,
            is_sure: sure.is_sure_of(simple),
            by_no_command,
            takes_this_commands_output: !by_no_command && stand.closes_what_opened_at.is_none(),
        });
    }

    fn substitutions(
        &self,
        simple: &Simple,
        scope: &Scope,
        folder: Option<&Folder>,
        walked: &mut Walked,
    ) {
        for substitution in simple.substitutions_it_runs() {
            if !self.substituted_before.contains(substitution) {
                let before = walked.found.len();
                self.text(substitution, scope.inside(), folder.cloned(), walked);
                for found in &mut walked.found[before..] {
                    found.ran_in.within_substitutions.push(substitution.clone());
                }
            }
        }
    }

    fn simple(
        &self,
        simple: &Simple,
        nth: usize,
        opens_piped_group: bool,
        scope: &Scope,
        folder: Option<&Folder>,
        walked: &mut Walked,
    ) -> Option<Folder> {
        let read = scope.read(simple);
        let nth_found = walked.found.len();
        let its_folder = folder.filter(|_| !read.runs_in_another_folder).cloned();
        let home = read.home_the_call_sets().map(str::to_owned);
        if let Some(ran) = &read.ran {
            let variables = read.variables();
            if is_known_only_when_it_runs(&read.typed, &ran.program) {
                walked.cannot_read_call(
                    &read.typed,
                    ran,
                    WhyUnread::ItsProgramIsKnownOnlyWhenItRuns,
                );
            }
            walked.found.push(Found {
                ran_in: RanIn {
                    ran: ran.clone(),
                    program_as_typed: read.typed.clone(),
                    is_run_by_sudo: read.is_run_by_sudo,
                    folder: its_folder.as_ref().map(|folder| folder.named.clone()),
                    before_cd: its_folder
                        .as_ref()
                        .and_then(|folder| folder.before_cd.clone()),
                    place: self.around.place.clone(),
                    redirected_into: scope.redirected_into(simple),
                    opened_for_writing: Vec::new(),
                    filled_in_later: scope
                        .filled_in_later
                        .iter()
                        .cloned()
                        .chain(read.filled_in_later)
                        .collect(),
                    fed_by: Vec::new(),
                    has_unresolved_expansions: scope.has_unresolved_expansions(simple),
                    given_on_its_input: read.input.text().map(str::to_owned),
                    is_fed_by_a_pipe: read.input == Input::FromAPipe,
                    substitutes: scope.substitutes(simple),
                    within_substitutions: Vec::new(),
                    runs_output_of: Vec::new(),
                    variables,
                    shell_script_is_read_whole: false,
                },
                itself_in_step: Some(nth),
                exit: read.exit,
                exit_given_instead_by: None,
                input: read.input.clone(),
                folder_is_in_doubt: scope.folder_is_in_doubt,
                is_sure: true,
            });
        }
        if !self.sight.substitutions_before_pipeline {
            self.substitutions(simple, scope, folder, walked);
        }
        let Some(ran) = read.ran else {
            return folder.cloned();
        };
        let (found_before, unread_before) = (walked.found.len(), walked.unread.len());
        if ran.program == WRITES_ITS_INPUT {
            let text = match &read.input {
                Input::Text(text) => Some(text.as_str()),
                _ => None,
            };
            let keeps = ran.args.iter().any(|arg| APPENDS.contains(&arg.as_str()));
            let split = ran.args_as_sh_splits_them.iter().map(String::as_str);
            for file in with_commands_whole(split)
                .iter()
                .filter(|arg| !arg.starts_with('-'))
            {
                self.keeps_a_text_written(file, its_folder.as_deref(), text, keeps, walked);
            }
        }
        let runs = Runs {
            simple,
            ran: &ran,
            typed: &read.typed,
            nth_found,
        };
        let input = match read.input {
            Input::FromAPipe if opens_piped_group => Input::OfTheShell,
            input => input,
        };
        if let Some(LeftIn(there)) =
            self.held_with_its_input(runs, scope, its_folder, input, walked)
        {
            return there;
        }
        if ran.program == EVAL {
            let may_have_moved = walked.unread[unread_before..]
                .iter()
                .any(|unread| unread.because != WhyUnread::ScriptComesFromAPipe)
                || walked.found[found_before..]
                    .iter()
                    .any(|found| MOVES_THE_SHELL.contains(&found.ran_in.ran.program.as_str()));
            return folder.filter(|_| !may_have_moved).cloned();
        }
        self.leaves_the_shell_in(&ran, folder, home.as_deref())
    }

    fn held_with_its_input(
        &self,
        runs: Runs<'_>,
        scope: &Scope,
        folder: Option<Folder>,
        input: Input,
        walked: &mut Walked,
    ) -> Option<LeftIn> {
        let its_own = match input {
            Input::OfTheShell => {
                return self.held_by(runs, scope, folder, walked);
            }
            Input::OfTheShellTakenByAWrapper => {
                walked.input.may_be_read_already = true;
                InputLeft::default()
            }
            source => walked.input.given(source),
        };
        let of_the_shell = std::mem::replace(&mut walked.input, its_own);
        let left_in = self.held_by(runs, scope, folder, walked);
        walked.input = of_the_shell;
        left_in
    }

    fn held_by(
        &self,
        runs: Runs<'_>,
        scope: &Scope,
        folder: Option<Folder>,
        walked: &mut Walked,
    ) -> Option<LeftIn> {
        let Runs { simple, ran, .. } = runs;
        let runs_its_input = through::is_a_shell_that_runs_its_input(ran);
        let input = runs_its_input.then(|| walked.take_a_script(runs)).flatten();
        let script = through::script_held_by(ran, input.as_deref());
        let elsewhere = through::run_elsewhere_by(ran);
        if script.is_none() && elsewhere.is_none() {
            let left_in = self.file_run_by(runs, scope, folder, walked);
            walked.input.may_be_read_already |= !through::never_reads_its_input(&ran.program);
            return left_in;
        }
        if scope.is_too_deep() {
            walked.cannot_read_call(&ran.program, ran, WhyUnread::ScriptsAreNestedTooDeep);
            return None;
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
            inside.elsewhere(elsewhere, runs, scope, walked);
        }
        None
    }

    fn file_run_by(
        &self,
        runs: Runs<'_>,
        scope: &Scope,
        folder: Option<Folder>,
        walked: &mut Walked,
    ) -> Option<LeftIn> {
        let is_opened = !matches!(self.sight.files_run, FilesRun::NotOpened)
            && self.around.place == Place::ThisMachine
            && !scope.is_too_deep();
        if !is_opened {
            return None;
        }
        let run = FileRun::by(runs.ran, runs.typed)?;
        let file = self.file_named(&run.word, folder.as_deref())?;
        if self.files_around.contains(&file) {
            return None;
        }
        let nth = walked.scripts.len();
        if let Some(up_to) = self.sight.up_to
            && nth > up_to.script
        {
            return None;
        }
        let TextWritten { text, is_whole, .. } = match self.text_to_follow(&file, walked) {
            Ok(written) => written?,
            Err(why) => {
                self.could_not_read(&file, why);
                return None;
            }
        };
        let lines = text.lines().count();
        let in_sight = match self.sight.up_to {
            Some(up_to) if up_to.script == nth => first_lines(&text, up_to.lines),
            _ => text,
        };
        let in_shell = run.shell_text(&in_sight)?;
        walked.found[runs.nth_found]
            .ran_in
            .shell_script_is_read_whole = is_whole && run.is_in_shell(&in_sight);
        walked.scripts.push(ScriptRun {
            file: file.path().to_path_buf(),
            lines,
            in_shell: in_shell.clone(),
        });
        let mut inside = self.of_what_is_given_to(runs.simple);
        inside.files_around.push(file);
        let left_in = inside.text(&in_shell, scope.given_to(runs.simple), folder, walked);
        run.in_this_shell.then_some(LeftIn(left_in))
    }

    fn could_not_read(&self, file: &FileNamed, why: NotRead) {
        if let FilesRun::OnDisk(scripts) = self.sight.files_run {
            scripts.not_read(file.path(), why);
        }
    }

    fn file_named(&self, word: &str, folder: Option<&Path>) -> Option<FileNamed> {
        FileNamed::by(word, folder, |file| self.sight.on_disk(file))
    }

    fn text_to_follow(
        &self,
        file: &FileNamed,
        walked: &Walked,
    ) -> Result<Option<TextWritten>, NotRead> {
        if walked.scripts.len() >= MOST_FILES_IN_A_CALL {
            return Err(NotRead::TooMany);
        }
        let on_disk = match self.sight.files_run {
            FilesRun::OnDisk(scripts) => file.on_disk().map(|path| (scripts, path)),
            FilesRun::NotOpened | FilesRun::WrittenByTheCall => None,
        };
        let written = match (walked.texts_written.get(file), on_disk) {
            (Some(written), _) => written.clone(),
            (None, Some((scripts, path))) => TextWritten::whole(&scripts.on_disk(path)?),
            (None, None) => return Ok(None),
        };
        let TextWritten { text, is_whole, .. } = &written;
        if !*is_whole {
            if text.trim().is_empty() {
                return Err(NotRead::WrittenInAWayNotFollowed);
            }
            self.could_not_read(file, NotRead::WrittenInAWayNotFollowed);
        }
        as_a_script(text)?;
        let was_reviewed =
            *is_whole && on_disk.is_some_and(|(scripts, path)| scripts.is_as_committed(path, text));
        if was_reviewed {
            return Ok(None);
        }
        if self.files_around.len() >= DEEPEST_FILE_READ {
            return Err(NotRead::TooDeep);
        }
        Ok(Some(written))
    }

    fn keeps_a_text_written(
        &self,
        word: &str,
        folder: Option<&Path>,
        text: Option<&str>,
        keeps_what_was_there: bool,
        walked: &mut Walked,
    ) {
        if matches!(self.sight.files_run, FilesRun::NotOpened)
            || self.around.place != Place::ThisMachine
        {
            return;
        }
        let Some(file) = self.file_named(word, folder) else {
            return;
        };
        let written = walked.texts_written.get(&file);
        let before = match (written, self.sight.files_run, file.on_disk()) {
            (Some(written), ..) if keeps_what_was_there || file.may_be_another_file_each_time() => {
                written.clone()
            }
            _ if !keeps_what_was_there => TextWritten::whole(""),
            (_, FilesRun::OnDisk(scripts), Some(path)) => match scripts.on_disk(path) {
                Ok(text) => TextWritten::whole(&text),
                Err(NotRead::Missing) => TextWritten::whole(""),
                Err(_) => TextWritten::default(),
            },
            _ => TextWritten::default(),
        };
        walked.texts_written.insert(file, before.then(text));
    }

    fn elsewhere(self, elsewhere: Elsewhere, runs: Runs<'_>, scope: &Scope, walked: &mut Walked) {
        if !elsewhere.is_given_the_input {
            let of_the_shell = std::mem::take(&mut walked.input);
            let given_nothing = Elsewhere {
                is_given_the_input: true,
                ..elsewhere
            };
            self.elsewhere(given_nothing, runs, scope, walked);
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
            script = walked.take_a_script(runs).unwrap_or_default();
        }
        let there = Walk {
            around: Around {
                place: elsewhere.place,
                shells_hold,
                is_ended_by_timeout: false,
            },
            sight: Sight {
                is_there: is_named_plainly,
                ..self.sight
            },
            ..self
        };
        there.text(
            &script,
            scope.elsewhere(),
            elsewhere.folder.map(Folder::at),
            walked,
        );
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

    fn leaves_the_shell_in(
        &self,
        ran: &Ran,
        folder: Option<&Folder>,
        home_the_call_sets: Option<&str>,
    ) -> Option<Folder> {
        if !MOVES_THE_SHELL.contains(&ran.program.as_str()) {
            return folder.cloned();
        }
        let named = ran.directory_named().map(String::as_str);
        let target = match ran.program.as_str() {
            "cd" => named.or(home_the_call_sets).unwrap_or("~"),
            "popd" => return None,
            _ => named?,
        };
        let from = folder.map(|folder| folder.named.as_path());
        let there = match (self.in_its_checkout(target, from), target) {
            (Some(there), _) => there,
            (None, "~") => self.home()?,
            (None, home) if HOME.contains(&home) && !self.sight.keeps_variables_in_folders => {
                self.home()?
            }
            (None, target) if self.sight.keeps_variables_in_folders && target.starts_with('$') => {
                return Some(Folder {
                    named: PathBuf::from(target),
                    before_cd: folder.cloned().map(Arc::new),
                });
            }
            (None, target) => match target.strip_prefix('~') {
                Some(rest) => self.home()?.join(rest.strip_prefix('/')?),
                None if Path::new(target).is_absolute() => PathBuf::from(target),
                None => folder?.join(target),
            },
        };
        if self.sight.keeps_variables_in_folders && names_a_variable(&there) {
            let before_cd = folder
                .filter(|_| !target.starts_with(['/', '~']))
                .and_then(|folder| folder.before_cd.clone());
            return Some(Folder {
                named: there,
                before_cd,
            });
        }
        (self.sight.is_there)(&there).then(|| Folder::at(there))
    }
}

fn first_step_piped_into_the_last(steps: &[Step<'_>], nth: usize, sure: &Sure) -> Option<usize> {
    let step = steps[nth];
    let subshell_before = step
        .commands
        .first()
        .filter(|first| first.is_fed_by_a_pipe)
        .map(|_| {
            let deeper = |earlier: &&Step<'_>| earlier.subshells.len() > step.subshells.len();
            nth - steps[..nth].iter().rev().take_while(deeper).count()
        });
    let blocks_closed = (0..step.commands.len().saturating_sub(1))
        .filter_map(|at| sure.of_the_command((nth, at)).closes_what_opened_at)
        .map(|(opened_in, _)| opened_in);
    let itself = (step.commands.len() > 1).then_some(nth);
    subshell_before
        .into_iter()
        .chain(blocks_closed)
        .chain(itself)
        .min()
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
    fn a_python_environment_is_held_as_the_folder_it_is_from_anywhere() {
        for (command, removed) in [
            (
                ". .venv/bin/activate && cd /tmp && rm $VIRTUAL_ENV",
                "/w/.venv",
            ),
            ("source ../a/Scripts/activate.fish; rm $VIRTUAL_ENV", "/a"),
            (". bin/activate; rm $VIRTUAL_ENV", "/w"),
            (". /a/bin/activate; rm $VIRTUAL_ENV", "/a"),
            (". ~/a/bin/activate; rm $VIRTUAL_ENV", "~/a"),
            (". \"$HOME/a/bin/activate\"; rm $VIRTUAL_ENV", "$HOME/a"),
            (
                "cd $A; . .venv/bin/activate; rm $VIRTUAL_ENV",
                "$VIRTUAL_ENV",
            ),
            (". $(pwd)/a/bin/activate; rm $VIRTUAL_ENV", "$VIRTUAL_ENV"),
        ] {
            let ran = everything_ran_from(command, Path::new("/w"));
            let last = ran.iter().find(|found| found.ran.program == "rm").unwrap();
            assert_eq!(last.ran.args, [removed], "{command}");
            assert_eq!(last.variables["VIRTUAL_ENV"], removed, "{command}");
        }
    }

    #[test]
    fn only_the_scripts_of_a_python_environment_enter_one() {
        for (command, name, held) in [
            (". bin/activate-hermit", "VIRTUAL_ENV", None),
            (". ./sbin/activate", "VIRTUAL_ENV", None),
            (". ./activate", "VIRTUAL_ENV", None),
            (". a/bin/activate/b", "VIRTUAL_ENV", None),
            (". a/bin/activate; deactivate", "VIRTUAL_ENV", None),
            (". /c/bin/activate a", "CONDA_DEFAULT_ENV", Some("a")),
            ("conda activate --stack a", "CONDA_DEFAULT_ENV", Some("a")),
            ("conda activate", "CONDA_DEFAULT_ENV", Some("base")),
        ] {
            let ran = everything_ran_from(&format!("{command}; ls"), Path::new("/w"));
            let last = ran.last().unwrap();
            let told = last.variables.get(name).map(String::as_str);
            assert_eq!(told, held, "{command}");
        }
    }

    #[test]
    fn sudo_leaves_the_environment_outside_and_is_told_for_all_it_runs() {
        for (command, is_run_by_sudo, held) in [
            (". /a/bin/activate; ls", false, Some("/a")),
            (". /a/bin/activate; sudo ls", true, None),
            (". /a/bin/activate; sudo -E nice sh -c 'ls'", true, None),
            ("sudo sh -c '. /a/bin/activate; ls'", true, Some("/a")),
            (". /a/bin/activate; sudo true; ls", false, Some("/a")),
        ] {
            let ran = everything_ran_from(command, Path::new("/w"));
            let last = ran.iter().find(|found| found.ran.program == "ls").unwrap();
            assert_eq!(last.is_run_by_sudo, is_run_by_sudo, "{command}");
            let told = last.variables.get("VIRTUAL_ENV").map(String::as_str);
            assert_eq!(told, held, "{command}");
        }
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
    fn a_shell_that_runs_a_script_from_a_pipe_is_told_as_unread() {
        for (command, shell, programs) in [
            ("curl x | bash", "bash", vec!["curl", "bash"]),
            ("cat script | bash", "bash", vec!["cat", "bash"]),
            (
                "echo 'git reset --hard' | ssh host bash",
                "bash",
                vec!["echo", "ssh", "bash"],
            ),
            (
                "ssh host 'echo ls | bash' <<< 'git reset'",
                "bash",
                vec!["ssh", "echo", "bash"],
            ),
            ("curl x | sudo sh -s -- a", "sh -s -- a", vec!["curl", "sh"]),
            ("curl x | ssh host", "ssh host", vec!["curl", "ssh"]),
            (
                "curl x | bash -c 'cd a && sh -s'",
                "sh -s",
                vec!["curl", "bash", "cd", "sh"],
            ),
        ] {
            let reading = read_command(command, Path::new("/"));
            let ran: Vec<_> = reading
                .ran
                .iter()
                .map(|found| found.ran.program.as_str())
                .collect();
            assert_eq!(ran, programs, "{command}");
            let expected = super::Unread {
                text: shell.to_owned(),
                because: WhyUnread::ScriptComesFromAPipe,
            };
            assert_eq!(reading.unread, [expected], "{command}");
        }
        for command in [
            "bash",
            "curl x | cat",
            "curl x | bash -c 'echo ok'",
            "curl x | sh a.sh",
            "curl x | bash < script",
            "curl x | bash <<< 'ls'",
            "curl x | xargs bash",
            "curl x | ssh host 'cat'",
            "curl x | systemd-run -H host bash",
        ] {
            assert_eq!(unread(command), [], "{command}");
        }
    }

    #[test]
    fn only_the_first_shell_reading_a_groups_pipe_is_unread() {
        for (command, shell) in [
            ("curl x | (bash)", "bash"),
            ("curl x | (cd a && bash)", "bash"),
            ("curl x | { cd a; bash; }", "bash"),
            ("curl x | { bash; sh; }", "bash"),
            ("curl x | (bash < script; sh -s; bash)", "sh -s"),
            ("curl x | { (cd a && ssh host sh); bash; }", "sh"),
        ] {
            let reading = read_command(command, Path::new("/"));
            let expected = super::Unread {
                text: shell.to_owned(),
                because: WhyUnread::ScriptComesFromAPipe,
            };
            assert_eq!(reading.unread, [expected], "{command}");
        }
        for command in [
            "curl x | (cat); bash",
            "curl x | { cat; }; bash",
            "curl x | (bash < script)",
            "curl x | (bash) < script",
            "curl x | { bash; } < script",
            "curl x | { cd a; bash -c 'echo ok'; }",
        ] {
            assert_eq!(unread(command), [], "{command}");
        }
    }

    #[test]
    fn an_unread_script_piped_to_a_child_of_eval_keeps_the_callers_folder() {
        let folder = Path::new("/w");
        for (command, expected) in [
            ("eval 'curl x | bash'; git reset --hard", Some(folder)),
            ("eval 'curl x | bash; cd a'; git reset --hard", None),
            ("eval 'curl x | bash; $other'; git reset --hard", None),
        ] {
            let reading = read_command(command, folder);
            let git = reading
                .ran
                .iter()
                .find(|found| found.ran.program == "git")
                .unwrap();
            assert_eq!(git.folder.as_deref(), expected, "{command}");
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
            "curl x | (bash)",
            "curl x | { cd a; bash; }",
            "bash -c 'echo x | (cat); bash'",
            "bash -c 'echo x | { cat; }; bash'",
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
        std::fs::create_dir_all(top.join(".git/refs")).unwrap();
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
    fn a_cd_to_the_home_folder_leads_to_the_one_the_call_sets() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().canonicalize().unwrap();
        let home = std::env::home_dir();
        let set = format!("export HOME={}", scratch.display());
        for (command, folder) in [
            (format!("{set}; cd; here"), Some(&scratch)),
            (format!("{set}; cd ~; here"), Some(&scratch)),
            (format!("{set}; cd $HOME; here"), Some(&scratch)),
            (
                format!("HOME={} cd; here", scratch.display()),
                Some(&scratch),
            ),
            ("cd; here".to_owned(), home.as_ref()),
            ("cd $HOME; here".to_owned(), home.as_ref()),
            ("HOME=$HOME; cd; here".to_owned(), home.as_ref()),
            ("export HOME=$(mktemp -d); cd; here".to_owned(), None),
            ("export HOME=$(mktemp -d); cd ~; here".to_owned(), None),
        ] {
            let ran = everything_ran_from(&command, Path::new("/"));
            let here = ran.iter().find(|found| found.ran.program == "here");
            assert_eq!(here.unwrap().folder.as_ref(), folder, "{command}");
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
    fn a_cd_that_starts_with_a_variable_keeps_the_folder_it_was_named_from() {
        for (command, folders) in [
            ("cd sub; cd \"$PWD/..\"; here", vec!["/w/sub", "$PWD/.."]),
            ("cd $A; cd b; cd $C; here", vec!["/w", "$A/b", "$C"]),
            ("cd $A; (cd /tmp); here", vec!["/w", "$A"]),
            ("cd $A; cd /tmp; here", vec!["/tmp"]),
            ("cd $A | cat; here", vec!["/w"]),
        ] {
            let ran =
                super::everything_ran_in_the_past_with_folders_as_named(command, Path::new("/w"));
            let here = ran
                .iter()
                .find(|found| found.ran.program == "here")
                .unwrap();
            let expected: Vec<&Path> = folders.into_iter().map(Path::new).collect();
            assert_eq!(here.folders_as_named(), expected, "{command}");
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
    fn redirects_keep_their_order_and_say_whose_output_they_take() {
        let ran = everything_ran_from(
            "echo x >> a; { echo y; echo z; } > b; > c && git add .; (cd /tmp && make) > d",
            Path::new("/"),
        );
        let opened: Vec<_> = ran
            .iter()
            .flat_map(|command| {
                command.opened_for_writing.iter().map(|output| {
                    (
                        command.ran.program.as_str(),
                        output.file.as_path(),
                        output.appends,
                        output.takes_this_commands_output,
                    )
                })
            })
            .collect();
        assert_eq!(
            opened,
            [
                ("echo", Path::new("/a"), true, true),
                ("echo", Path::new("/b"), false, false),
                ("git", Path::new("/c"), false, false),
                ("cd", Path::new("/d"), false, false),
            ]
        );
    }

    #[test]
    fn a_command_is_told_with_the_substitutions_its_words_hold_and_those_it_runs_within() {
        for (command, substitutes, within) in [
            ("tool \"$(a b)\" `c`", vec!["a b", "c"], vec![]),
            ("tool '$(a b)' \"\\$(c)\"", vec![], vec![]),
            ("x=$(a b); tool \"$x\"", vec!["a b"], vec![]),
            ("x=\"$(a b)\" sh -c 'tool \"$x\"'", vec!["a b"], vec![]),
            ("echo \"$(a $(tool))\"", vec![], vec!["tool", "a $(tool)"]),
            ("tool <<EOF\nof $(a b)\nEOF", vec!["a b"], vec![]),
            ("tool <<'EOF'\nof $(a b)\nEOF", vec![], vec![]),
            ("cat <<EOF\nof $(tool)\nEOF", vec![], vec!["tool"]),
            ("bash <<EOF\nls $(tool)\nEOF", vec![], vec!["tool"]),
        ] {
            let ran = everything_ran_from(command, Path::new("/"));
            let tool = ran.iter().find(|found| found.ran.program == "tool");
            let tool = tool.unwrap();
            assert_eq!(tool.substitutes, substitutes, "{command}");
            assert_eq!(tool.within_substitutions, within, "{command}");
        }
    }

    #[test]
    fn a_command_is_told_to_be_fed_by_a_pipe_unless_it_is_given_another_input() {
        for (command, is_fed) in [
            ("a | tool", true),
            ("a | tool < b", false),
            ("a | tool <<< b", false),
            ("tool | a", false),
        ] {
            let ran = everything_ran_from(command, Path::new("/"));
            let tool = ran.iter().find(|found| found.ran.program == "tool");
            assert_eq!(tool.unwrap().is_fed_by_a_pipe, is_fed, "{command}");
        }
    }

    #[test]
    fn a_pipe_from_a_group_does_not_take_just_the_last_echo() {
        for (command, from_echo) in [
            ("echo a | tool", true),
            ("{ echo a; echo b; } | tool", false),
            ("(echo a; echo b) | tool", false),
        ] {
            let ran = everything_ran_from(command, Path::new("/"));
            let tool = ran.last().unwrap();
            assert!(tool.is_fed_by_a_pipe, "{command}");
            let echo = tool
                .fed_by
                .last()
                .is_some_and(|found| found.ran.program == "echo");
            assert_eq!(echo, from_echo, "{command}");
        }
    }

    #[test]
    fn words_and_input_distinguish_shell_expansions_from_literals() {
        for (command, unresolved) in [
            ("echo '$x'", false),
            ("x=target; echo \"$x\"", false),
            ("echo \"$x\"", true),
            ("echo \"$(cat patterns)\"", true),
            ("cat <<EOF\n$x\nEOF", true),
            ("cat <<'EOF'\n$x\nEOF", false),
            ("cat <<< \"$x\"", true),
        ] {
            let ran = everything_ran_from(command, Path::new("/"));
            assert_eq!(ran[0].has_unresolved_expansions, unresolved, "{command}");
        }
    }

    #[test]
    fn a_command_is_told_with_the_text_it_is_given_on_its_input() {
        for (command, text) in [
            ("tool -F - <<'EOF'\na\nb\nEOF", Some("a\nb\n")),
            ("x=a; tool <<< \"$x\"", Some("a")),
            ("x=a; tool <<EOF\n$x \\$x $y\nEOF", Some("a \\$x $y")),
            ("x=a; tool <<'EOF'\n$x\nEOF", Some("$x")),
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
