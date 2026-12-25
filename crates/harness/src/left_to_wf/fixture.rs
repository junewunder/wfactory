use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use wf::anyhow::{self, Context};
use wf::guard::where_it_is_or_would_be;
use wf::report::shell::git::{Act, Checkout, Does, GitCall, GitWords, what_git_would_do};
use wf::report::shell::{Ran, RanIn, everything_ran_from};

use super::{GIT, ShellCall, readings, with_each_substitution};

const TEMPORARY: [&str; 2] = ["/tmp", "/var/tmp"];
const FILE_URL: &str = "file://";
const ENDS_THE_FLAGS: &str = "--";
const SETS_FOR_ONE_CALL: &str = "-c";
const SETS_FROM_THE_ENVIRONMENT: &str = "--config-env";
const STARTS_IN: &str = "-C";
const NAMES_A_REPOSITORY: [&str; 2] = ["--git-dir", "--work-tree"];
const MOVES_A_PUSH: [&str; 4] = ["remote.", "url.", "branch.", "include"];
const TAKES_SETTINGS_AWAY: [&str; 3] = ["unset", "section", "edit"];
const FILLED_IN_AS_IT_RUNS: [char; 2] = ['$', '`'];

const MKTEMP: &str = "mktemp";
const MADE_BY_MKTEMP: &str = "made-by-mktemp";
const TOLD_APART_AS: &str = "--told-apart-as=";
const MAKES_A_FOLDER: [&str; 6] = ["-d", "--directory", "-dt", "-td", "-dq", "-qd"];
const IS_A_NAME_IN_THE_TEMPORARY_FOLDER: [&str; 5] = ["-t", "-dt", "-td", "--tmpdir", "-p"];
const CHANGES_NO_PLACE: [&str; 2] = ["-q", "--quiet"];
const MKTEMP_FILLS_IN: &str = "XXX";

const BRINGS_A_FOLDER: [&str; 4] = ["cp", "ln", "mv", "rsync"];
const NAMES_WHERE_IT_GOES_FIRST: char = 't';
const MATCHES_SEVERAL: [char; 4] = ['*', '?', '[', '{'];
const HOLDS_A_REPOSITORY: &str = ".git";
const PLACES_A_WORK_TREE: [&str; 2] = ["add", "move"];

struct TakesAValue {
    letters: &'static [char],
    long: &'static [&'static str],
}

const OF_INIT: TakesAValue = TakesAValue {
    letters: &['b'],
    long: &[
        "--initial-branch",
        "--object-format",
        "--ref-format",
        "--separate-git-dir",
        "--template",
    ],
};
const OF_CLONE: TakesAValue = TakesAValue {
    letters: &['b', 'c', 'j', 'o', 'u'],
    long: &[
        "--branch",
        "--bundle-uri",
        "--config",
        "--depth",
        "--filter",
        "--jobs",
        "--origin",
        "--reference",
        "--reference-if-able",
        "--ref-format",
        "--revision",
        "--separate-git-dir",
        "--server-option",
        "--shallow-exclude",
        "--shallow-since",
        "--template",
        "--upload-pack",
    ],
};
const OF_REMOTE: TakesAValue = TakesAValue {
    letters: &['m', 't'],
    long: &["--master", "--track"],
};
const OF_WORKTREE: TakesAValue = TakesAValue {
    letters: &['b', 'B'],
    long: &["--reason"],
};
const REPO: &str = "--repo";
const OF_PUSH: TakesAValue = TakesAValue {
    letters: &['o'],
    long: &[
        "--exec",
        "--push-option",
        "--receive-pack",
        "--recurse-submodules",
        REPO,
    ],
};

pub fn is_pushed_to(call: &ShellCall, at: usize) -> anyhow::Result<bool> {
    let push = &call.ran[at];
    let named = &call.ran_in_folders_as_named;
    let (Some(from), Some(before)) = (named.get(at), named.get(..at)) else {
        return Ok(false);
    };
    if named.len() != call.ran.len() || before.iter().any(may_bring_a_repository) {
        return Ok(false);
    }
    let before: Vec<&RanIn> = before
        .iter()
        .filter(|found| found.ran.program == GIT)
        .collect();
    if moves_the_push(GitWords::of(&push.ran.args).before)
        || is_pointed_elsewhere(&call.text)
        || before.iter().any(|found| may_move_a_later_push(found))
    {
        return Ok(false);
    }
    let folder = folder_git_starts_in(from);
    if before
        .iter()
        .any(|found| may_make_a_work_tree_around(found, folder.as_deref()))
    {
        return Ok(false);
    }
    let made_by: Vec<&RanIn> = before
        .into_iter()
        .filter(|found| {
            let made = repository_made_by(found);
            made.is_some_and(|made| folder.as_ref().is_some_and(|from| from.starts_with(made)))
        })
        .collect();
    let address = destination(&from.ran).filter(|named| is_an_address(named));
    let is_cloned_from_elsewhere = || {
        made_by
            .iter()
            .any(|found| !is_made_from_a_temporary_folder(found))
    };
    if address.is_none() && is_cloned_from_elsewhere() {
        return Ok(false);
    }
    let on_disk = match &push.folder {
        Some(folder) => what_git_would_do(&push.ran, folder)?,
        None => None,
    };
    let Some(GitCall {
        checkout: Some(checkout),
        does,
        ..
    }) = on_disk
    else {
        let is_temporary =
            address.is_none_or(|address| is_in_a_temporary_folder(&address, folder.as_deref()));
        return Ok(!made_by.is_empty() && is_temporary && !names_another_machine(&push.ran));
    };
    let Does::Acts(acts) = does else {
        return Ok(false);
    };
    for act in acts {
        if let Act::Pushes(push) = act
            && !all_are_temporary(&checkout, &push.remote)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn moves_the_push(before: &[String]) -> bool {
    before.iter().enumerate().any(|(at, word)| {
        word.starts_with(SETS_FROM_THE_ENVIRONMENT)
            || (word == SETS_FOR_ONE_CALL
                && before.get(at + 1).is_some_and(|setting| {
                    let setting = setting.to_ascii_lowercase();
                    MOVES_A_PUSH.iter().any(|key| setting.starts_with(key))
                }))
    })
}

fn is_pointed_elsewhere(call: &str) -> bool {
    proof::POINTS_GIT_ELSEWHERE
        .iter()
        .any(|variable| call.contains(&format!("{variable}=")))
}

fn args_of(ran: &Ran) -> &[String] {
    let is_one_word_for_several = GitWords::of(&ran.args).name.contains(char::is_whitespace);
    if is_one_word_for_several {
        &ran.args_as_sh_splits_them
    } else {
        &ran.args
    }
}

fn names_another_machine(ran: &Ran) -> bool {
    readings(ran).any(|args| {
        GitWords::of(args)
            .without_text_it_only_handles()
            .iter()
            .any(|word| may_be_on_another_machine(word))
    })
}

fn may_be_on_another_machine(word: &str) -> bool {
    let is_a_url = word.contains("://") && !word.starts_with(FILE_URL);
    let is_as_scp_writes_it = word.split_once(':').is_some_and(|(host, _)| {
        host.contains(['@', '.']) && !host.contains('/') && !host.contains(char::is_whitespace)
    });
    is_a_url || is_as_scp_writes_it
}

fn may_move_a_later_push(found: &RanIn) -> bool {
    let words = GitWords::of(args_of(&found.ran));
    let folder = folder_git_starts_in(found);
    let is_temporary = |address: &str| is_in_a_temporary_folder(address, folder.as_deref());
    names_another_machine(&found.ran)
        || match words.name {
            "remote" => {
                let operands = OF_REMOTE.operands(words.args);
                let address = match operands.first() {
                    Some(&"add") => operands.get(2),
                    Some(&"set-url") if !words.args.iter().any(|word| word == "--delete") => {
                        operands.get(2)
                    }
                    Some(&("set-url" | "rename")) => None,
                    _ => return false,
                };
                !address.is_some_and(|address| is_temporary(address))
            }
            "config" => {
                let takes_away = words.args.iter().any(|word| {
                    word == "-e" || TAKES_SETTINGS_AWAY.iter().any(|what| word.contains(what))
                });
                let moving = words.args.iter().enumerate().find_map(|(at, word)| {
                    let key = word.to_ascii_lowercase();
                    let moves = key.starts_with(FILLED_IN_AS_IT_RUNS)
                        || MOVES_A_PUSH.iter().any(|begins| key.starts_with(begins));
                    moves.then_some((at, key))
                });
                moving.is_some_and(|(at, key)| {
                    let is_an_address = key.starts_with("remote.") && key.ends_with("url");
                    takes_away
                        || words
                            .args
                            .get(at + 1)
                            .is_some_and(|value| !is_an_address || !is_temporary(value))
                })
            }
            _ => false,
        }
}

fn may_bring_a_repository(found: &RanIn) -> bool {
    let Ran { program, args, .. } = &found.ran;
    if !BRINGS_A_FOLDER.contains(&program.as_str()) {
        return false;
    }
    let (flags, mut operands): (Vec<&String>, Vec<&String>) =
        args.iter().partition(|arg| arg.starts_with('-'));
    if !flags
        .iter()
        .any(|flag| flag.contains(NAMES_WHERE_IT_GOES_FIRST))
    {
        operands.pop();
    }
    let folder = found
        .folder
        .as_ref()
        .and_then(|folder| settled(folder.to_str()?, None));
    operands.into_iter().any(|source| {
        source.contains(MATCHES_SEVERAL)
            || settled(source, folder.as_deref()).is_none_or(|source| {
                source.is_dir()
                    || source
                        .components()
                        .any(|part| part.as_os_str() == HOLDS_A_REPOSITORY)
            })
    })
}

fn may_make_a_work_tree_around(found: &RanIn, folder: Option<&Path>) -> bool {
    let words = GitWords::of(args_of(&found.ran));
    let operands = OF_WORKTREE.operands(words.args);
    let Some((does, places)) = operands.split_first() else {
        return false;
    };
    let starts_in = folder_git_starts_in(found);
    words.name == "worktree"
        && PLACES_A_WORK_TREE.contains(does)
        && places.iter().any(
            |place| match (settled(place, starts_in.as_deref()), folder) {
                (Some(place), Some(folder)) => folder.starts_with(place),
                _ => true,
            },
        )
}

fn folder_git_starts_in(found: &RanIn) -> Option<PathBuf> {
    let shell_is_in = found.folder.as_ref()?.to_str()?;
    let mut folder = settled(shell_is_in, None)?;
    let mut before = GitWords::of(args_of(&found.ran)).before.iter();
    while let Some(word) = before.next() {
        if NAMES_A_REPOSITORY
            .iter()
            .any(|names| word.starts_with(names))
        {
            return None;
        }
        if word == SETS_FOR_ONE_CALL {
            before.next();
        } else if word == STARTS_IN {
            folder = settled(before.next()?, Some(&folder))?;
        }
    }
    Some(folder)
}

fn repository_made_by(found: &RanIn) -> Option<PathBuf> {
    let words = GitWords::of(args_of(&found.ran));
    let folder = folder_git_starts_in(found)?;
    match words.name {
        "init" => match OF_INIT.operands(words.args).first() {
            Some(there) => settled(there, Some(&folder)),
            None => Some(folder),
        },
        "clone" => {
            let operands = OF_CLONE.operands(words.args);
            let there = match operands.get(1) {
                Some(there) => (*there).to_owned(),
                None => folder_named_after(operands.first()?, words.args)?,
            };
            settled(&there, Some(&folder))
        }
        _ => None,
    }
}

fn folder_named_after(source: &str, args: &[String]) -> Option<String> {
    let source = source.trim_end_matches('/');
    let source = source.strip_suffix("/.git").unwrap_or(source);
    let name = source.rsplit('/').next()?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    let is_bare = args
        .iter()
        .any(|arg| ["--bare", "--mirror"].contains(&arg.as_str()));
    Some(format!("{name}{}", if is_bare { ".git" } else { "" }))
}

fn is_made_from_a_temporary_folder(found: &RanIn) -> bool {
    let words = GitWords::of(args_of(&found.ran));
    let folder = folder_git_starts_in(found);
    words.name != "clone"
        || OF_CLONE
            .operands(words.args)
            .first()
            .is_some_and(|source| is_in_a_temporary_folder(source, folder.as_deref()))
}

fn destination(push: &Ran) -> Option<String> {
    let args = GitWords::of(args_of(push)).args;
    let by_flag = || {
        args.iter().enumerate().find_map(|(at, word)| {
            let after = word.strip_prefix(REPO)?;
            match after.strip_prefix('=') {
                Some(named) => Some(named),
                None => args.get(at + 1).map(String::as_str),
            }
        })
    };
    OF_PUSH
        .operands(args)
        .first()
        .copied()
        .or_else(by_flag)
        .map(str::to_owned)
}

fn is_an_address(named: &str) -> bool {
    named.starts_with('.') || named.contains(['/', ':']) || named.contains(FILLED_IN_AS_IT_RUNS)
}

impl TakesAValue {
    fn operands<'a>(&self, args: &'a [String]) -> Vec<&'a str> {
        let mut operands = Vec::new();
        let mut words = args.iter().map(String::as_str);
        while let Some(word) = words.next() {
            if word == ENDS_THE_FLAGS {
                operands.extend(words);
                break;
            }
            if !word.starts_with('-') {
                operands.push(word);
            } else if self.is_followed_by_its_value(word) {
                words.next();
            }
        }
        operands
    }

    fn is_followed_by_its_value(&self, flag: &str) -> bool {
        self.long.contains(&flag)
            || (!flag.starts_with("--")
                && flag
                    .find(self.letters)
                    .is_some_and(|at| at + 1 == flag.len()))
    }
}

fn all_are_temporary(checkout: &Checkout, remote: &str) -> anyhow::Result<bool> {
    let addresses = match git(checkout, &["remote", "get-url", "--push", "--all", remote])? {
        Some(addresses) => addresses,
        None => git(checkout, &["ls-remote", "--get-url", remote])?.unwrap_or_default(),
    };
    let from = checkout.work_tree.as_deref().unwrap_or(&checkout.git_dir);
    Ok(!addresses.is_empty()
        && addresses
            .lines()
            .all(|address| address.contains('/') && is_in_a_temporary_folder(address, Some(from))))
}

fn is_in_a_temporary_folder(address: &str, from: Option<&Path>) -> bool {
    let path = address.strip_prefix(FILE_URL).unwrap_or(address);
    !path.contains(':') && settled(path, from).is_some_and(|there| is_temporary(&there))
}

fn is_temporary(there: &Path) -> bool {
    TEMPORARY
        .iter()
        .map(PathBuf::from)
        .chain([std::env::temp_dir()])
        .any(|folder| there.starts_with(where_it_is_or_would_be(&folder)))
}

fn settled(named: &str, from: Option<&Path>) -> Option<PathBuf> {
    let named = with_what_mktemp_makes(named);
    if named.contains(FILLED_IN_AS_IT_RUNS) || named.starts_with('~') {
        return None;
    }
    let path = Path::new(&named);
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        from?.join(path)
    };
    let goes_back = path.components().any(|part| {
        let name = part.as_os_str().to_string_lossy();
        name == "-" || name.starts_with('+')
    });
    (!goes_back).then(|| {
        path.canonicalize()
            .unwrap_or_else(|_| where_it_is_or_would_be(&without_steps_up(&path)))
    })
}

fn without_steps_up(path: &Path) -> PathBuf {
    path.components().fold(PathBuf::new(), |mut path, part| {
        match part {
            Component::ParentDir => {
                path.pop();
            }
            part => path.push(part),
        }
        path
    })
}

fn with_what_mktemp_makes(named: &str) -> String {
    [("$(", ')'), ("`", '`')]
        .into_iter()
        .find_map(|(begins, ends)| {
            let (command, below) = named.strip_prefix(begins)?.split_once(ends)?;
            let told_apart_as = makes_a_temporary_folder(command)?;
            let made = std::env::temp_dir().join(format!("{MADE_BY_MKTEMP}-{told_apart_as}"));
            Some(format!("{}{below}", made.display()))
        })
        .unwrap_or_else(|| named.to_owned())
}

pub fn with_each_mktemp_told_apart(command: &str) -> String {
    let mut seen = 0_usize;
    with_each_substitution(command, |inside| {
        let args = inside
            .trim_start()
            .strip_prefix(MKTEMP)
            .filter(|args| args.starts_with(char::is_whitespace));
        match args {
            Some(args) => {
                seen += 1;
                format!("{MKTEMP} {TOLD_APART_AS}{seen}{args}")
            }
            None => inside.to_owned(),
        }
    })
}

fn makes_a_temporary_folder(command: &str) -> Option<String> {
    let ran = everything_ran_from(command, Path::new("/"));
    let [only] = ran.as_slice() else {
        return None;
    };
    let (told_apart_as, args) = only.ran.args.split_first()?;
    let told_apart_as = told_apart_as.strip_prefix(TOLD_APART_AS)?;
    let has_one_of = |flags: &[&str]| args.iter().any(|arg| flags.contains(&arg.as_str()));
    let is_named_there = has_one_of(&IS_A_NAME_IN_THE_TEMPORARY_FOLDER);
    let is_temporary_folder = command.trim_start().starts_with(MKTEMP)
        && only.ran.program == MKTEMP
        && has_one_of(&MAKES_A_FOLDER)
        && args.iter().all(|arg| {
            let is_a_known_flag = MAKES_A_FOLDER
                .iter()
                .chain(&IS_A_NAME_IN_THE_TEMPORARY_FOLDER)
                .chain(&CHANGES_NO_PLACE)
                .any(|flag| flag == arg);
            let is_a_name = !arg.contains('/') && !arg.contains(FILLED_IN_AS_IT_RUNS);
            is_a_known_flag
                || (is_named_there && is_a_name && arg.contains(MKTEMP_FILLS_IN))
                || (!arg.contains(FILLED_IN_AS_IT_RUNS)
                    && Path::new(arg).is_absolute()
                    && is_temporary(&where_it_is_or_would_be(&without_steps_up(Path::new(arg)))))
        });
    is_temporary_folder.then(|| told_apart_as.to_owned())
}

fn git(checkout: &Checkout, args: &[&str]) -> anyhow::Result<Option<String>> {
    let mut command = Command::new(GIT);
    for variable in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    let output = command
        .arg("--git-dir")
        .arg(&checkout.git_dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run git {}", args.join(" ")))?;
    Ok(output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned()))
}
