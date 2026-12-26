use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use lane::shell_join;

use super::scope::HOME;
use super::through::TIMEOUT;
use super::{
    Joint, Part, Pipeline, SHELLS, Simple, TIME_FLAG, WHERE_THE_CHECKOUT_BEGINS, Word,
    is_assignment, is_duration, normal, only_reads, parts, program_named, program_of,
};

const STEERS: [&str; 17] = [
    "if", "then", "else", "elif", "fi", "while", "until", "for", "do", "done", "case", "esac",
    "select", "function", "coproc", "{", "!",
];
const MOVES: [&str; 3] = ["cd", "pushd", "popd"];
const WAITS: [&str; 2] = ["sleep", "wait"];
const DOES_NOTHING_FOR_A_JOB: [&str; 13] = [
    ":", "[", "[[", "date", "echo", "exit", "false", "printf", "set", "test", "true", "ulimit",
    "umask",
];
const ONLY_FILTERS: [&str; 8] = [
    "awk", "column", "less", "more", "sed", "sort", "tee", "uniq",
];
const STARTS_WHAT_FOLLOWS: [&str; 3] = ["command", "exec", "nohup"];
const FOLLOWS_A_FILE: [&str; 3] = ["-f", "-F", "--follow"];
const TIMEOUT_FLAGS_WITH_A_VALUE: [&str; 4] = ["-k", "-s", "--kill-after", "--signal"];
const GIVES_A_SCRIPT: [&str; 2] = ["-c", "-lc"];
const RUNS_WHAT_FOLLOWS_ITS_FLAGS: [&str; 11] = [
    "command", "env", "exec", "ionice", "nice", "nohup", "setsid", "stdbuf", "sudo", "time",
    TIMEOUT,
];
const CANNOT_BE_READ_OR_GIVEN_TO_BASH: [&str; 5] =
    ["autoload", "eval", "noglob", "setopt", "unsetopt"];
const ONLY_A_SHELL_HAS: [&str; 7] = [
    "alias", "export", "read", "readonly", "trap", "unalias", "unset",
];
const SH_LACKS_OR_READS_OTHERWISE: [&str; 13] = [
    ".",
    "builtin",
    "declare",
    "disown",
    "echo",
    "enable",
    "let",
    "local",
    "mapfile",
    "readarray",
    "shopt",
    "source",
    "typeset",
];
const LOST_IN_READING: [&str; 2] = ["|&", ">|"];
const MAY_MEAN_ANOTHER_THING_IN_SH: [&str; 10] =
    ["$", "`", "(", "[", "{", "**", "<<<", "&>", "|&", "source "];
const EVERY_FOLDER_BELOW_IN_SOME_SHELLS: &str = "**";
const ARITHMETIC: &str = "$((";
const HOLDS_WHAT_IS_THROWN_AWAY: [&str; 3] = ["/dev/", "/tmp/", "/var/tmp/"];
const ENDS_A_LOG: [&str; 4] = [".err", ".log", ".out", ".txt"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Typed {
    Runs(AsAJob),
    OnlyWaitsOrPrepares,
    CannotTell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AsAJob {
    pub(crate) below: Option<String>,
    pub(crate) ended_after: Option<SignedDuration>,
    steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    follows: Joint,
    stages: Vec<Stage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stage {
    sets: Vec<JobWord>,
    words: Vec<JobWord>,
    redirects: Vec<(String, Option<JobWord>)>,
    shape: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct JobWord {
    text: String,
    is_filled_in_by_the_shell: bool,
}

struct NotAJob;

enum Weight {
    Heavy,
    OnlyReads,
    Waits,
    Nothing,
}

struct Weighed {
    follows: Joint,
    part: Part,
    folder: Option<PathBuf>,
}

pub(crate) fn read_as_a_job(command: &str, folder: &Path, top: &Path) -> Typed {
    read(command, folder, top).unwrap_or(Typed::CannotTell)
}

fn read(command: &str, folder: &Path, top: &Path) -> Result<Typed, NotAJob> {
    let found = parts(command);
    let steers = found
        .parts
        .iter()
        .flat_map(|part| &part.pipeline.commands)
        .any(steers);
    let lacks_a_target = found.parts.iter().any(|part| {
        let commands = part.pipeline.commands.iter().chain(&part.redirects_alone);
        commands
            .flat_map(|simple| &simple.redirects)
            .any(|(op, target)| target.is_none() && op.ends_with(['<', '>', '&']))
    });
    if found.is_cut_off || steers || lacks_a_target {
        return Err(NotAJob);
    }
    let mut stands_in = Some(folder.to_path_buf());
    let mut moved_within: Vec<Vec<usize>> = Vec::new();
    let mut heavy: Vec<Weighed> = Vec::new();
    let mut readers: Vec<Weighed> = Vec::new();
    let mut waits = false;
    let mut only_joined_by_and = true;
    for mut part in found.parts {
        without_filters(&mut part.pipeline);
        only_joined_by_and &= part.follows == Joint::And;
        if let [simple] = part.pipeline.commands.as_slice()
            && let Some(target) = moves_to(simple)?
        {
            moved_within.push(part.subshells.clone());
            stands_in = stands_in.and_then(|from| moved(&from, &target, top));
            continue;
        }
        let weight = weight(&part.pipeline);
        let mut weighed = Weighed {
            follows: Joint::Sequence,
            part,
            folder: stands_in.clone(),
        };
        match weight {
            Weight::Nothing => {}
            Weight::Waits => waits = true,
            Weight::OnlyReads => readers.push(weighed),
            Weight::Heavy => {
                if weighed.part.follows == Joint::Or && !heavy.is_empty() {
                    return Err(NotAJob);
                }
                if only_joined_by_and {
                    weighed.follows = Joint::And;
                }
                only_joined_by_and = true;
                heavy.push(weighed);
            }
        }
    }
    let kept = if heavy.is_empty() { readers } else { heavy };
    let Some(first) = kept.first() else {
        return Ok(Typed::OnlyWaitsOrPrepares);
    };
    let is_moved_elsewhere = moved_within
        .iter()
        .any(|within| !first.part.subshells.starts_with(within));
    let is_many = kept.len() > 1;
    if waits && kept.iter().all(|kept| is_a_reader(&kept.part.pipeline)) {
        return Ok(Typed::OnlyWaitsOrPrepares);
    }
    if waits
        || is_moved_elsewhere
        || (is_many && found.grouped)
        || kept
            .iter()
            .any(|kept| kept.part.then == Joint::Background || kept.folder != first.folder)
        || (is_many && kept.iter().all(|kept| is_a_reader(&kept.part.pipeline)))
    {
        return Err(NotAJob);
    }
    let stands_in = first.folder.clone().ok_or(NotAJob)?;
    if let [Weighed { part, .. }] = kept.as_slice()
        && let Some(given) = script_given_to_a_shell(&part.pipeline, command)?
    {
        return match read(given.script, &stands_in, top)? {
            Typed::Runs(job) => job.within(&given).map(Typed::Runs),
            other => Ok(other),
        };
    }
    let below = stands_in.strip_prefix(top).map_err(|_| NotAJob)?;
    let mut ended_after = None;
    let steps: Vec<Step> = kept
        .iter()
        .map(|kept| {
            let commands = &kept.part.pipeline.commands;
            let last = commands.len() - 1;
            let stages = commands
                .iter()
                .enumerate()
                .map(|(nth, simple)| {
                    let (stage, limit) = stage(simple, command, nth == last)?;
                    ended_after = ended_after.max(limit);
                    Ok(stage)
                })
                .collect::<Result<_, NotAJob>>()?;
            Ok(Step {
                follows: kept.follows,
                stages,
            })
        })
        .collect::<Result<_, NotAJob>>()?;
    let keeps_a_pipe_or_redirect = steps.iter().any(|step| {
        step.stages.len() > 1 || step.stages.iter().any(|stage| !stage.redirects.is_empty())
    });
    if keeps_a_pipe_or_redirect && LOST_IN_READING.iter().any(|lost| command.contains(lost)) {
        return Err(NotAJob);
    }
    Ok(Typed::Runs(AsAJob {
        below: Some(below.to_string_lossy().into_owned()).filter(|below| !below.is_empty()),
        ended_after,
        steps,
    }))
}

fn steers(simple: &Simple) -> bool {
    simple.is_only_data()
        || simple
            .words
            .first()
            .is_some_and(|word| !word.quoted && STEERS.contains(&word.text.as_str()))
}

fn without_filters(pipeline: &mut Pipeline) {
    while pipeline.commands.len() > 1 && pipeline.commands.last().is_some_and(is_a_filter) {
        pipeline.commands.pop();
    }
}

fn is_a_filter(simple: &Simple) -> bool {
    let words = the_command_itself(&simple.words).words;
    words.first().is_none_or(|program| {
        ONLY_FILTERS.contains(&program_of(program).as_str()) || reads_only(words)
    })
}

fn reads_only(words: &[Word]) -> bool {
    let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
    texts
        .split_first()
        .is_some_and(|(program, args)| only_reads(&program_named(program), args))
}

fn is_a_reader(pipeline: &Pipeline) -> bool {
    pipeline
        .commands
        .iter()
        .all(|simple| reads_only(the_command_itself(&simple.words).words))
}

fn weight(pipeline: &Pipeline) -> Weight {
    if let [simple] = pipeline.commands.as_slice() {
        let words = the_command_itself(&simple.words).words;
        let Some(program) = words.first().map(program_of) else {
            return Weight::Nothing;
        };
        let follows_a_file = program == "tail"
            && words
                .iter()
                .any(|word| FOLLOWS_A_FILE.contains(&word.text.as_str()));
        if WAITS.contains(&program.as_str()) || follows_a_file {
            return Weight::Waits;
        }
        if DOES_NOTHING_FOR_A_JOB.contains(&program.as_str()) {
            return Weight::Nothing;
        }
    }
    if pipeline.commands.is_empty() {
        Weight::Nothing
    } else if is_a_reader(pipeline) {
        Weight::OnlyReads
    } else {
        Weight::Heavy
    }
}

fn moves_to(simple: &Simple) -> Result<Option<Word>, NotAJob> {
    let Some((program, args)) = the_command_itself(&simple.words).words.split_first() else {
        return Ok(None);
    };
    if !MOVES.contains(&program.text.as_str()) {
        return Ok(None);
    }
    let [target] = args else {
        return Err(NotAJob);
    };
    let is_known = if target.text.starts_with(WHERE_THE_CHECKOUT_BEGINS) {
        target.variables.is_empty() && target.live.is_empty() && target.substitutions.len() == 1
    } else {
        !target.text.starts_with('-') && !word(target, "")?.is_filled_in_by_the_shell
    };
    is_known.then(|| Some(target.clone())).ok_or(NotAJob)
}

fn moved(from: &Path, target: &Word, top: &Path) -> Option<PathBuf> {
    if let Some(below) = target.text.strip_prefix(WHERE_THE_CHECKOUT_BEGINS) {
        return Some(normal(&top.join(below.trim_start_matches('/'))));
    }
    let mut there = target.text.clone();
    for home in target.variables.iter().rev() {
        there.replace_range(home.at.clone(), std::env::home_dir()?.to_str()?);
    }
    let to = normal(&from.join(there));
    let real = to.canonicalize().ok();
    Some(real.filter(|real| real.starts_with(top)).unwrap_or(to))
}

struct Itself<'w> {
    sets: Vec<&'w Word>,
    words: &'w [Word],
    ended_after: Option<SignedDuration>,
}

fn the_command_itself(words: &[Word]) -> Itself<'_> {
    let mut itself = Itself {
        sets: Vec::new(),
        words,
        ended_after: None,
    };
    while let Some((first, rest)) = itself.words.split_first() {
        let after = |skipped: usize| rest.get(skipped..).unwrap_or_default();
        itself.words = match program_of(first).as_str() {
            _ if is_assignment(first) => {
                itself.sets.push(first);
                rest
            }
            "time" if !first.quoted => after(usize::from(
                rest.first().is_some_and(|word| word.text == TIME_FLAG),
            )),
            "env" if rest.first().is_some_and(is_assignment) => rest,
            TIMEOUT => {
                let mut limit_at = 0;
                while let Some(flag) = rest.get(limit_at).filter(|word| word.text.starts_with('-'))
                {
                    let takes_the_next = TIMEOUT_FLAGS_WITH_A_VALUE.contains(&flag.text.as_str());
                    limit_at += if takes_the_next { 2 } else { 1 };
                }
                let Some(limit) = rest.get(limit_at).filter(|word| is_duration(&word.text)) else {
                    return itself;
                };
                itself.ended_after = length_of(&limit.text);
                after(limit_at + 1)
            }
            program
                if STARTS_WHAT_FOLLOWS.contains(&program)
                    && rest.first().is_some_and(|word| !word.text.starts_with('-')) =>
            {
                rest
            }
            _ => return itself,
        };
    }
    itself
}

fn length_of(duration: &str) -> Option<SignedDuration> {
    let (number, seconds) = match duration.char_indices().next_back()? {
        (at, 's') => (&duration[..at], 1.0),
        (at, 'm') => (&duration[..at], 60.0),
        (at, 'h') => (&duration[..at], 3600.0),
        (at, 'd') => (&duration[..at], 86400.0),
        _ => (duration, 1.0),
    };
    let length: f64 = number.parse().ok()?;
    SignedDuration::try_from_secs_f64(length * seconds).ok()
}

fn is_given_a_script(words: &[Word]) -> bool {
    let is_a_shell = |word: &Word| SHELLS.contains(&program_of(word).as_str());
    let runs_another = words
        .first()
        .is_some_and(|program| RUNS_WHAT_FOLLOWS_ITS_FLAGS.contains(&program_of(program).as_str()));
    let shell_at = if runs_another {
        words.iter().position(is_a_shell)
    } else {
        words.first().filter(|first| is_a_shell(first)).map(|_| 0)
    };
    let Some(shell_at) = shell_at else {
        return false;
    };
    let mut rest = words[shell_at + 1..].iter().map(|word| word.text.as_str());
    while let Some(flag) = rest.next().filter(|word| word.starts_with(['-', '+'])) {
        if flag.starts_with("--") {
            continue;
        }
        if flag.contains('c') {
            return true;
        }
        if flag.ends_with(['o', 'O']) {
            rest.next();
        }
    }
    false
}

struct GivenToAShell<'s> {
    script: &'s str,
    sets: Vec<JobWord>,
    ended_after: Option<SignedDuration>,
}

fn script_given_to_a_shell<'p>(
    pipeline: &'p Pipeline,
    command: &str,
) -> Result<Option<GivenToAShell<'p>>, NotAJob> {
    let [simple] = pipeline.commands.as_slice() else {
        return Ok(None);
    };
    let itself = the_command_itself(&simple.words);
    if !is_given_a_script(itself.words) {
        return Ok(None);
    }
    let [_, gives, script] = itself.words else {
        return Err(NotAJob);
    };
    let is_read_whole = GIVES_A_SCRIPT.contains(&gives.text.as_str())
        && script.variables.is_empty()
        && script.substitutions.is_empty()
        && script.live.is_empty()
        && simple.heredoc.is_none()
        && simple.here_string.is_none()
        && simple
            .redirects
            .iter()
            .all(|(op, target)| a_job_keeps_what_goes_there(op, target.as_ref()));
    if !is_read_whole {
        return Err(NotAJob);
    }
    let sets = itself.sets.into_iter().map(|set| word(set, command));
    Ok(Some(GivenToAShell {
        script: &script.text,
        sets: sets.collect::<Result<_, _>>()?,
        ended_after: itself.ended_after,
    }))
}

fn only_bash_has(program: &str) -> bool {
    SH_LACKS_OR_READS_OTHERWISE.contains(&program)
}

fn only_a_shell_has(program: &str) -> bool {
    ONLY_A_SHELL_HAS.contains(&program) || (only_bash_has(program) && program != "echo")
}

fn stage(
    simple: &Simple,
    command: &str,
    is_last: bool,
) -> Result<(Stage, Option<SignedDuration>), NotAJob> {
    if simple.heredoc.is_some() || simple.here_string.is_some() {
        return Err(NotAJob);
    }
    let itself = the_command_itself(&simple.words);
    let program = itself.words.first().map(|program| program.text.as_str());
    let is_only_in_a_shell = program.is_some_and(only_a_shell_has);
    if is_given_a_script(itself.words)
        || program.is_some_and(|program| CANNOT_BE_READ_OR_GIVEN_TO_BASH.contains(&program))
        || (is_only_in_a_shell && !itself.sets.is_empty())
    {
        return Err(NotAJob);
    }
    let redirects: Vec<(String, Option<Word>)> = simple
        .redirects
        .iter()
        .filter(|(op, target)| !(is_last && a_job_keeps_what_goes_there(op, target.as_ref())))
        .cloned()
        .collect();
    let shape = Simple {
        words: itself.words.to_vec(),
        redirects: redirects.clone(),
        ..Simple::default()
    }
    .shape_without_paths();
    let stage = Stage {
        sets: itself
            .sets
            .into_iter()
            .map(|set| word(set, command))
            .collect::<Result<_, _>>()?,
        words: itself
            .words
            .iter()
            .map(|one| word(one, command))
            .collect::<Result<_, _>>()?,
        redirects: redirects
            .into_iter()
            .map(|(op, target)| {
                let target = target.map(|target| word(&target, command)).transpose()?;
                Ok((op, target))
            })
            .collect::<Result<_, NotAJob>>()?,
        shape,
    };
    Ok((stage, itself.ended_after))
}

fn a_job_keeps_what_goes_there(op: &str, target: Option<&Word>) -> bool {
    op.contains('>')
        && target.is_none_or(|target| {
            HOLDS_WHAT_IS_THROWN_AWAY
                .iter()
                .any(|folder| target.text.starts_with(folder))
                || ENDS_A_LOG.iter().any(|end| target.text.ends_with(end))
        })
}

fn is_plain(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_-./+,:=@%".contains(c)
}

fn word(word: &Word, command: &str) -> Result<JobWord, NotAJob> {
    let text = &word.text;
    let needs_the_sessions_shell = word.array.is_some()
        || text.contains(ARITHMETIC)
        || word.live.contains(['$', '~'])
        || word.variables.iter().any(|variable| variable.name != HOME);
    if needs_the_sessions_shell {
        return Err(NotAJob);
    }
    let mut outside = text.clone();
    for script in &word.substitutions {
        let is_unsure = MAY_MEAN_ANOTHER_THING_IN_SH
            .iter()
            .any(|unsure| script.contains(unsure));
        if word.quoted || is_unsure {
            return Err(NotAJob);
        }
        outside = outside.replacen(&format!("$({script})"), "", 1).replacen(
            &format!("`{script}`"),
            "",
            1,
        );
    }
    let has_a_pattern = word.live.contains(['*', '?', '[']);
    let has_a_choice = word.live.contains('{') && (outside.contains(',') || outside.contains(".."));
    let is_filled_in_by_the_shell = !word.substitutions.is_empty() || has_a_pattern;
    let can_stand_unquoted = outside
        .chars()
        .all(|c| is_plain(c) || (has_a_pattern && "*?[]!".contains(c)));
    let escapes_a_pattern = ["\\*", "\\?", "\\["]
        .iter()
        .any(|escaped| command.contains(escaped));
    if has_a_choice
        || (is_filled_in_by_the_shell && !can_stand_unquoted)
        || (has_a_pattern
            && (word.quoted
                || escapes_a_pattern
                || outside.contains(EVERY_FOLDER_BELOW_IN_SOME_SHELLS)))
    {
        return Err(NotAJob);
    }
    Ok(JobWord {
        text: text.clone(),
        is_filled_in_by_the_shell,
    })
}

impl JobWord {
    fn typed(&self) -> String {
        if self.is_filled_in_by_the_shell {
            self.text.clone()
        } else {
            shell_join(std::slice::from_ref(&self.text))
        }
    }
}

impl Stage {
    fn words_with_what_it_sets(&self) -> impl Iterator<Item = &JobWord> {
        self.sets.iter().chain(&self.words)
    }

    fn all_words_mut(&mut self) -> impl Iterator<Item = &mut JobWord> {
        let targets = self
            .redirects
            .iter_mut()
            .filter_map(|(_, target)| target.as_mut());
        self.sets.iter_mut().chain(&mut self.words).chain(targets)
    }

    fn typed(&self) -> String {
        let env = (!self.sets.is_empty()).then(|| String::from("env"));
        let words = self.words_with_what_it_sets().map(JobWord::typed);
        let redirects = self.redirects.iter().map(|(op, target)| match target {
            Some(target) => format!("{op}{}", target.typed()),
            None => op.clone(),
        });
        let typed: Vec<String> = env.into_iter().chain(words).chain(redirects).collect();
        typed.join(" ")
    }

    fn is_only_in_a_shell(&self) -> bool {
        let program = self.words.first();
        program.is_some_and(|program| only_a_shell_has(&program.text))
    }

    fn needs_bash(&self) -> bool {
        let program = self.words.first().map(|program| program.text.as_str());
        program.is_some_and(only_bash_has)
            || self
                .redirects
                .iter()
                .any(|(op, _)| op.starts_with('&') || op.ends_with('&'))
    }

    fn program(&self) -> Option<String> {
        self.words.first().map(|word| program_named(&word.text))
    }
}

impl AsAJob {
    fn within(mut self, given: &GivenToAShell<'_>) -> Result<AsAJob, NotAJob> {
        self.ended_after = match (self.ended_after, given.ended_after) {
            (Some(inner), Some(outer)) => Some(inner.min(outer)),
            (inner, outer) => inner.or(outer),
        };
        for stage in self.steps.iter_mut().flat_map(|step| &mut step.stages) {
            if stage.is_only_in_a_shell() && !given.sets.is_empty() {
                return Err(NotAJob);
            }
            stage.sets.splice(0..0, given.sets.iter().cloned());
        }
        Ok(self)
    }

    fn joined(&self, of_a_stage: impl Fn(&Stage) -> String) -> String {
        let mut text = String::new();
        for (nth, step) in self.steps.iter().enumerate() {
            text.push_str(match step.follows {
                _ if nth == 0 => "",
                Joint::And => " && ",
                _ => "; ",
            });
            let stages: Vec<String> = step.stages.iter().map(&of_a_stage).collect();
            text.push_str(&stages.join(" | "));
        }
        text
    }

    pub(crate) fn shape(&self) -> String {
        let shape = self.joined(|stage| stage.shape.clone());
        match &self.below {
            Some(below) => format!("cd {below} && {shape}"),
            None => shape,
        }
    }

    pub(crate) fn argv(&self) -> Vec<String> {
        if self.below.is_none()
            && let [step] = self.steps.as_slice()
            && let [stage] = step.stages.as_slice()
            && stage.redirects.is_empty()
            && !stage.is_only_in_a_shell()
            && !stage
                .words_with_what_it_sets()
                .any(|word| word.is_filled_in_by_the_shell)
        {
            let env = (!stage.sets.is_empty()).then(|| String::from("env"));
            let words = stage.words_with_what_it_sets();
            return env
                .into_iter()
                .chain(words.map(|word| word.text.clone()))
                .collect();
        }
        let text = self.joined(Stage::typed);
        let text = match &self.below {
            Some(below) => {
                let below = shell_join(&[format!("./{below}")]);
                format!("cd {below} && {text}")
            }
            None => text,
        };
        let mut stages = self.steps.iter().flat_map(|step| &step.stages);
        let shell = if stages.any(Stage::needs_bash) {
            "bash"
        } else {
            "sh"
        };
        vec![String::from(shell), String::from("-c"), text]
    }

    pub(crate) fn programs(&self) -> Vec<String> {
        self.steps
            .iter()
            .flat_map(|step| &step.stages)
            .filter_map(Stage::program)
            .collect()
    }

    pub(crate) fn commands(&self) -> Vec<Vec<&str>> {
        self.steps
            .iter()
            .flat_map(|step| &step.stages)
            .map(|stage| stage.words.iter().map(|word| word.text.as_str()).collect())
            .collect()
    }

    pub(crate) fn with_words_replaced(
        &self,
        replaced: impl Fn(&[String]) -> Vec<Option<String>>,
    ) -> AsAJob {
        let mut job = self.clone();
        for stage in job.steps.iter_mut().flat_map(|step| &mut step.stages) {
            let texts: Vec<String> = stage
                .all_words_mut()
                .map(|word| word.text.clone())
                .collect();
            for (word, other) in stage.all_words_mut().zip(replaced(&texts)) {
                if let Some(text) = other {
                    *word = JobWord {
                        text,
                        is_filled_in_by_the_shell: false,
                    };
                }
            }
        }
        if let Some(below) = &mut job.below
            && let Some(Some(other)) = replaced(std::slice::from_ref(below)).pop()
        {
            *below = other;
        }
        job
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::SignedDuration;

    use super::{AsAJob, Typed, read_as_a_job};

    fn read(command: &str) -> Typed {
        read_as_a_job(command, Path::new("/w/a"), Path::new("/w/a"))
    }

    fn job(command: &str) -> AsAJob {
        match read(command) {
            Typed::Runs(job) => job,
            other => panic!("{command}: {other:?}"),
        }
    }

    #[test]
    fn what_a_job_would_run_leaves_out_filters_and_what_only_stood_around_it() {
        for typed in [
            "cargo test",
            "cargo test 2>&1 | tail -20",
            "cd /w/a && cargo test 2>&1 | grep -v ok | tee /tmp/a | tail -3; echo $?",
            "timeout -k 5 600 cargo test > /tmp/log 2>&1; tail -5 /tmp/log",
            "time cargo test || echo failed",
            "bash -c 'cargo test | tail'",
            "(cd /w/a && cargo test)",
            "git status && ls && cargo test",
        ] {
            assert_eq!(job(typed).argv(), ["cargo", "test"], "{typed}");
            assert_eq!(job(typed).shape(), "cargo test", "{typed}");
        }
        assert_eq!(
            job("timeout 10m cargo test").ended_after,
            Some(SignedDuration::from_mins(10))
        );
    }

    #[test]
    fn what_needs_a_shell_is_given_to_one_with_its_quotes_kept() {
        for (typed, script) in [
            ("cd web && npm test", "cd ./web && npm test"),
            ("make -j$(nproc) all", "make -j$(nproc) all"),
            ("pytest tests/*.py", "pytest tests/*.py"),
            (
                "rm -rf out && make 'it'\\''s' | tail",
                "rm -rf out && make 'it'\\''s'",
            ),
            (
                "make a; ls && make b > made.bin",
                "make a; make b >made.bin",
            ),
            ("make a && ls && make b", "make a && make b"),
            ("cat list | xargs lint", "cat list | xargs lint"),
        ] {
            assert_eq!(job(typed).argv(), ["sh", "-c", script], "{typed}");
        }
        assert_eq!(job("lint src/'*.rs'").argv(), ["lint", "src/*.rs"]);
        assert_eq!(job("lint '{a,b}' > made").argv()[2], "lint '{a,b}' >made");
        assert_eq!(
            job("A='b c' make \"it's\" | tail").argv(),
            ["env", "A=b c", "make", "it's"]
        );
        assert_eq!(job("find . -name '*.rs' -exec wc {} +").argv()[3], "*.rs");
    }

    #[test]
    fn what_sh_lacks_or_reads_otherwise_is_given_to_bash() {
        for (typed, script) in [
            (
                "source .venv/bin/activate && pytest 2>&1 | tail -20",
                "source .venv/bin/activate && pytest",
            ),
            (". activate; make", ". activate; make"),
            ("source build.sh", "source build.sh"),
            ("make &> made.bin", "make &>made.bin"),
            ("make >& made.bin", "make >&made.bin"),
        ] {
            assert_eq!(job(typed).argv(), ["bash", "-c", script], "{typed}");
        }
        assert_eq!(
            job("export A=1 && make").argv(),
            ["sh", "-c", "export A=1 && make"]
        );
    }

    #[test]
    fn a_script_given_to_a_shell_is_read_with_the_limit_and_variables_set_around_it() {
        let limited = job("timeout 600 bash -c 'cargo test 2>&1 | tail -20'");
        assert_eq!(limited.argv(), ["cargo", "test"]);
        assert_eq!(limited.shape(), "cargo test");
        assert_eq!(limited.ended_after, Some(SignedDuration::from_mins(10)));
        for typed in [
            "timeout 60 bash -c 'timeout 600 make'",
            "timeout 600 bash -c 'timeout 60 make'",
        ] {
            let shorter = Some(SignedDuration::from_mins(1));
            assert_eq!(job(typed).ended_after, shorter, "{typed}");
        }
        assert_eq!(
            job("A=1 B=2 timeout 60 sh -c 'B=3 make all | tail'").argv(),
            ["env", "A=1", "B=2", "B=3", "make", "all"]
        );
        assert_eq!(
            job("A=1 sh -c 'make a && make b'").argv()[2],
            "env A=1 make a && env A=1 make b"
        );
    }

    #[test]
    fn a_move_through_the_home_variable_goes_where_the_shell_goes() {
        let top = std::env::home_dir().unwrap().join("no such/repo");
        let read = |typed: &str| read_as_a_job(typed, &top, &top);
        for home in ["~", "$HOME", "${HOME}"] {
            let quoted = if home == "~" {
                String::from("~/'no such/repo")
            } else {
                format!("\"{home}/no such/repo")
            };
            let end = if home == "~" { "'" } else { "\"" };
            let Typed::Runs(at_the_top) = read(&format!("cd {quoted}{end} && cargo test")) else {
                panic!("{home}");
            };
            assert_eq!(at_the_top.argv(), ["cargo", "test"], "{home}");
            let Typed::Runs(below) = read(&format!("cd {quoted}/web{end} && cargo test")) else {
                panic!("{home}");
            };
            assert_eq!(below.below.as_deref(), Some("web"), "{home}");
            let elsewhere = read(&format!("cd {home}/other && cargo test"));
            assert_eq!(elsewhere, Typed::CannotTell, "{home}");
        }
    }

    #[test]
    fn a_call_that_only_sleeps_or_waits_is_no_job() {
        for typed in [
            "sleep 60",
            "sleep 60; tail -5 log",
            "cd web && sleep 5 && echo done",
            "tail -f log | grep ready",
            "wait",
            "timeout 90 sleep 100",
            "timeout 90 bash -c 'sleep 60'",
        ] {
            assert_eq!(read(typed), Typed::OnlyWaitsOrPrepares, "{typed}");
        }
    }

    #[test]
    fn a_call_whose_time_or_words_are_not_one_commands_is_not_read_as_one() {
        for typed in [
            "sleep 30 && cargo test",
            "for x in a b; do make $x; done",
            "make $TARGET",
            "make $((1 + 2))",
            "cargo test &",
            "cd /elsewhere && cargo test",
            "cd a && make; cd ../b && make",
            "make a || make b",
            "cat <<EOF | sh\nmake\nEOF",
            "make 'left open",
            "pytest \"tests\"/*.py | tail",
            "prettier --check 'src'/*.ts",
            "prettier --check src/**/*.ts",
            "lint 'a'{1,2}",
            "make ${TARGET:-all}",
            "make \"$1\"",
            "cd ~ada/x && make",
            "cd web* && make",
            "python compare.py <(sort a.txt)",
            "python compare.py <(cat a.txt)",
            "python compare.py <(grep x a.txt) <(grep x b.txt)",
            "cargo test > >(grep x)",
            "cargo test | tee >(grep x)",
            "make |& convert",
            "make >| made.bin",
            "timeout 300 bash -c 'until grep -q done log; do sleep 5; done'",
            "bash -c \"make $TARGET\"",
            "bash -euo pipefail -c 'make | tail'",
            "nice -n 5 bash -c 'sleep 60'",
            "bash -c 'make a' && make b",
            "bash -c 'make a' > made.bin",
            "A=1 bash -c 'source env.sh && make'",
            "eval 'make | tail'",
        ] {
            assert_eq!(read(typed), Typed::CannotTell, "{typed}");
        }
    }
}
