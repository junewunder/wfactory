use wf::report::shell::Ran;

use crate::git_words::subcommand;

const GIT: &str = "git";
const ALWAYS_BRING_THEM: [&str; 6] = ["am", "cherry-pick", "merge", "pull", "rebase", "revert"];
const LEAVES_THE_FILES: [&str; 6] = ["clear", "create", "drop", "list", "show", "store"];
const RESETS_THE_FILES: [&str; 3] = ["--hard", "--keep", "--merge"];
const HEAD: &str = "HEAD";

struct BeginsABranch {
    letters: [char; 2],
    in_full: &'static [&'static str],
    discards: &'static [&'static str],
}

const CHECKOUT: BeginsABranch = BeginsABranch {
    letters: ['b', 'B'],
    in_full: &["orphan"],
    discards: &["force"],
};
const SWITCH: BeginsABranch = BeginsABranch {
    letters: ['c', 'C'],
    in_full: &["create", "force-create"],
    discards: &["discard-changes", "force"],
};
const DISCARDS: char = 'f';

pub fn are_brought_by(ran: &Ran) -> bool {
    if ran.program != GIT {
        return false;
    }
    let Some((name, args)) = subcommand(&ran.args) else {
        return false;
    };
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    let has_letter = |letter: char| {
        args.iter()
            .filter_map(|arg| arg.strip_prefix('-'))
            .any(|letters| !letters.starts_with('-') && letters.contains(letter))
    };
    match name {
        "checkout" => !CHECKOUT.keeps_the_files(args),
        "switch" => !SWITCH.keeps_the_files(args),
        "stash" => !args
            .first()
            .is_some_and(|does| LEAVES_THE_FILES.contains(&does.as_str())),
        "reset" => RESETS_THE_FILES.iter().any(|flag| has(flag)),
        "restore" => {
            let only_the_index = has("--staged") || has_letter('S');
            !only_the_index || has("--worktree") || has_letter('W')
        }
        _ => ALWAYS_BRING_THEM.contains(&name),
    }
}

impl BeginsABranch {
    fn keeps_the_files(&self, args: &[String]) -> bool {
        let mut begins_one = false;
        let mut words = args.iter();
        while let Some(word) = words.next() {
            if let Some(long) = word.strip_prefix("--") {
                let (name, is_attached) = match long.split_once('=') {
                    Some((name, _)) => (name, true),
                    None => (long, false),
                };
                if self.discards.contains(&name) {
                    return false;
                }
                if self.in_full.contains(&name) {
                    begins_one = true;
                    if !is_attached {
                        words.next();
                    }
                }
            } else if let Some(letters) = word.strip_prefix('-') {
                let named_from = letters.find(self.letters);
                if letters[..named_from.unwrap_or(letters.len())].contains(DISCARDS) {
                    return false;
                }
                if let Some(at) = named_from {
                    begins_one = true;
                    if at + 1 == letters.len() {
                        words.next();
                    }
                }
            } else if word != HEAD {
                return false;
            }
        }
        begins_one
    }
}
