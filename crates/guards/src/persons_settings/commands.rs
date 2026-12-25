use wf::report::shell::RanIn;
use wf::report::shell::git::GitWords;

use super::places::PersonsPlaces;
use super::{Changed, Kind};
use crate::switch_off::named_by;

const HELP: &str = "--help";
const SYSTEMCTL_KEEPS: [&str; 14] = [
    "enable",
    "disable",
    "reenable",
    "mask",
    "unmask",
    "link",
    "edit",
    "revert",
    "preset",
    "preset-all",
    "add-wants",
    "add-requires",
    "set-default",
    "set-property",
];
const SYSTEMCTL_CHANGES_NOTHING_HERE: [&str; 2] = ["--dry-run", "--root"];
const CRONTAB_ONLY_READS: [&str; 4] = ["-l", "-V", "-T", "-h"];
const DEFAULTS_CHANGES: [&str; 5] = ["write", "delete", "delete-all", "rename", "import"];
const PREFERENCES: &str = "Library/Preferences/";
const GSETTINGS_CHANGES: [&str; 3] = ["set", "reset", "reset-recursively"];
const GSETTINGS_TAKES_A_FOLDER: &str = "--schemadir";

const CONFIG: &str = "config";
const CONFIG_WORDS_THAT_READ: [&str; 2] = ["get", "list"];
const CONFIG_WORDS_THAT_WRITE: [&str; 5] =
    ["set", "unset", "rename-section", "remove-section", "edit"];
const CONFIG_FLAGS_THAT_WRITE: [&str; 8] = [
    "--add",
    "--replace-all",
    "--unset",
    "--unset-all",
    "--rename-section",
    "--remove-section",
    "--edit",
    "-e",
];
const CONFIG_FLAGS_THAT_READ: [&str; 2] = ["--list", "-l"];
const CONFIG_FLAGS_THAT_BEGIN_A_READ: &str = "--get";
const CONFIG_FILE_FLAGS: [&str; 2] = ["--file", "-f"];
const CONFIG_FLAGS_WITH_A_VALUE: [&str; 6] = [
    "--blob",
    "--type",
    "--default",
    "--comment",
    "--value",
    "--url",
];

pub fn set_by_a_command(found: &RanIn, person: &PersonsPlaces) -> Option<Changed> {
    let args = &found.ran.args;
    if args.iter().any(|arg| arg == HELP) {
        return None;
    }
    let kind = match found.ran.program.as_str() {
        "git" => return set_by_git(found, person),
        "systemctl" if systemctl_keeps_it(args) => Kind::Service,
        "crontab" if !has_a_flag_among(args, &CRONTAB_ONLY_READS) => Kind::Service,
        "defaults" if defaults_change(args) => Kind::Desktop,
        "gsettings" if gsettings_change(args) => Kind::Desktop,
        _ => return None,
    };
    Some(Changed {
        named: format!("what {} keeps", found.ran.program),
        kind,
    })
}

fn has_a_flag_among(args: &[String], flags: &[&str]) -> bool {
    args.iter()
        .any(|arg| flags.contains(&arg.split('=').next().unwrap_or(arg)))
}

fn operands(args: &[String]) -> impl Iterator<Item = &str> {
    args.iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'))
}

fn systemctl_keeps_it(args: &[String]) -> bool {
    !has_a_flag_among(args, &SYSTEMCTL_CHANGES_NOTHING_HERE)
        && operands(args)
            .next()
            .is_some_and(|does| SYSTEMCTL_KEEPS.contains(&does))
}

fn defaults_change(args: &[String]) -> bool {
    let mut operands = operands(args);
    let changes = operands
        .next()
        .is_some_and(|does| DEFAULTS_CHANGES.contains(&does));
    let is_a_file_of_its_own = operands
        .next()
        .is_some_and(|domain| domain.contains('/') && !domain.contains(PREFERENCES));
    changes && !is_a_file_of_its_own
}

fn gsettings_change(args: &[String]) -> bool {
    let after_the_folder = match args {
        [flag, _, rest @ ..] if flag == GSETTINGS_TAKES_A_FOLDER => rest,
        args => args,
    };
    operands(after_the_folder)
        .next()
        .is_some_and(|does| GSETTINGS_CHANGES.contains(&does))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum KeptIn {
    TheRepository,
    TheGlobalFile,
    TheSystemFile,
    File(String),
}

fn set_by_git(found: &RanIn, person: &PersonsPlaces) -> Option<Changed> {
    let words = GitWords::of(&found.ran.args);
    if words.name != CONFIG {
        return None;
    }
    let set = |name: &str| found.variables.get(name).cloned();
    let (usual, moved_to) = match written_by_git_config(words.args)? {
        KeptIn::TheRepository => return None,
        KeptIn::TheGlobalFile => (
            "git's global configuration",
            set("GIT_CONFIG_GLOBAL").or_else(|| Some(set("HOME")? + "/.gitconfig")),
        ),
        KeptIn::TheSystemFile => ("git's system configuration", set("GIT_CONFIG_SYSTEM")),
        KeptIn::File(file) => ("", Some(file)),
    };
    let Some(file) = moved_to else {
        return Some(Changed {
            named: usual.to_owned(),
            kind: Kind::Git,
        });
    };
    named_by(&file, found.folder.as_deref())
        .iter()
        .find_map(|file| person.holds(file))
        .map(|(place, kind)| Changed::at(&place, kind))
}

fn written_by_git_config(args: &[String]) -> Option<KeptIn> {
    let mut kept_in = KeptIn::TheRepository;
    let mut operands = Vec::new();
    let mut writes = false;
    let mut rest = args.iter().map(String::as_str);
    while let Some(word) = rest.next() {
        let (flag, joined) = match word.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => (word, None),
        };
        match flag {
            "--global" => kept_in = KeptIn::TheGlobalFile,
            "--system" => kept_in = KeptIn::TheSystemFile,
            flag if CONFIG_FILE_FLAGS.contains(&flag) => {
                kept_in = KeptIn::File(joined.or_else(|| rest.next())?.to_owned());
            }
            flag if CONFIG_FLAGS_WITH_A_VALUE.contains(&flag) => {
                if joined.is_none() {
                    rest.next();
                }
            }
            flag if CONFIG_FLAGS_THAT_WRITE.contains(&flag) => writes = true,
            flag if CONFIG_FLAGS_THAT_READ.contains(&flag)
                || flag.starts_with(CONFIG_FLAGS_THAT_BEGIN_A_READ) =>
            {
                return None;
            }
            flag if flag.starts_with('-') => {}
            _ => operands.push(word),
        }
    }
    let writes = writes
        || match operands.as_slice() {
            [does, ..] if CONFIG_WORDS_THAT_READ.contains(does) => false,
            [does, ..] if CONFIG_WORDS_THAT_WRITE.contains(does) => true,
            operands => operands.len() > 1,
        };
    writes.then_some(kept_in)
}
