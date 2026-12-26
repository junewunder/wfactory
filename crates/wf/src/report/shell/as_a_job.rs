use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use lane::shell_join;

use super::git::with_home;
use super::scope::HOME;
use super::through::{TIMEOUT, as_one_word};
use super::{
    Joint, Part, Pipeline, SHELLS, Simple, TIME_FLAG, WHERE_THE_CHECKOUT_BEGINS, Word, assigned_by,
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
    if found.is_cut_off || steers {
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
        && let Some(script) = script_given_to_a_shell(&part.pipeline)
    {
        return read(script, &stands_in, top);
    }
    let below = stands_in.strip_prefix(top).map_err(|_| NotAJob)?;
    let mut ended_after = None;
    let steps = kept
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

fn moves_to(simple: &Simple) -> Result<Option<String>, NotAJob> {
    let Some((program, args)) = the_command_itself(&simple.words).words.split_first() else {
        return Ok(None);
    };
    if !MOVES.contains(&program.text.as_str()) {
        return Ok(None);
    }
    let [target] = args else {
        return Err(NotAJob);
    };
    let starts_at_the_checkout = target.text.starts_with(WHERE_THE_CHECKOUT_BEGINS);
    if target.text.starts_with('-') || (!starts_at_the_checkout && word(target, "").is_err()) {
        return Err(NotAJob);
    }
    Ok(Some(target.text.clone()))
}

fn moved(from: &Path, target: &str, top: &Path) -> Option<PathBuf> {
    if let Some(below) = target.strip_prefix(WHERE_THE_CHECKOUT_BEGINS) {
        return Some(normal(&top.join(below.trim_start_matches('/'))));
    }
    let home = std::env::home_dir();
    let there = with_home(&[target.to_owned()], home.as_deref()).pop()?;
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

fn script_given_to_a_shell(pipeline: &Pipeline) -> Option<&str> {
    let [simple] = pipeline.commands.as_slice() else {
        return None;
    };
    let Itself {
        sets,
        words,
        ended_after,
    } = the_command_itself(&simple.words);
    let [shell, gives, script] = words else {
        return None;
    };
    let is_a_script = SHELLS.contains(&program_of(shell).as_str())
        && GIVES_A_SCRIPT.contains(&gives.text.as_str())
        && script.variables.is_empty()
        && script.substitutions.is_empty()
        && sets.is_empty()
        && ended_after.is_none()
        && simple.heredoc.is_none()
        && simple.here_string.is_none();
    is_a_script.then_some(script.text.as_str())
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
        || word.variables.iter().any(|variable| variable.name != HOME);
    if needs_the_sessions_shell {
        return Err(NotAJob);
    }
    let mut outside = text.clone();
    for script in &word.substitutions {
        if word.quoted || script.contains(['$', '`']) {
            return Err(NotAJob);
        }
        outside = outside.replacen(&format!("$({script})"), "", 1).replacen(
            &format!("`{script}`"),
            "",
            1,
        );
    }
    let has_a_pattern = !word.quoted && outside.contains(['*', '?', '[']);
    let has_a_choice =
        !word.quoted && outside.contains('{') && (outside.contains(',') || outside.contains(".."));
    let is_filled_in_by_the_shell = !word.substitutions.is_empty() || has_a_pattern;
    let can_stand_unquoted = outside
        .chars()
        .all(|c| is_plain(c) || (has_a_pattern && "*?[]!".contains(c)));
    let escapes_a_pattern = ["\\*", "\\?", "\\["]
        .iter()
        .any(|escaped| command.contains(escaped));
    if has_a_choice
        || (is_filled_in_by_the_shell && !can_stand_unquoted)
        || (has_a_pattern && escapes_a_pattern)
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
        let is_an_assignment = assigned_by(&self.text).is_some();
        if self.is_filled_in_by_the_shell {
            self.text.clone()
        } else if is_an_assignment {
            shell_join(std::slice::from_ref(&self.text))
        } else {
            as_one_word(&self.text)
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

    fn program(&self) -> Option<String> {
        self.words.first().map(|word| program_named(&word.text))
    }
}

impl AsAJob {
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
                let below = as_one_word(&format!("./{below}"));
                format!("cd {below} && {text}")
            }
            None => text,
        };
        vec![String::from("sh"), String::from("-c"), text]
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
        assert_eq!(
            job("A='b c' make \"it's\" | tail").argv(),
            ["env", "A=b c", "make", "it's"]
        );
        assert_eq!(job("find . -name '*.rs' -exec wc {} +").argv()[3], "*.rs");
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
        ] {
            assert_eq!(read(typed), Typed::CannotTell, "{typed}");
        }
    }
}
