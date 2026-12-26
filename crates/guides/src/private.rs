use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::Context;
use regex::Regex;
use wf::first_look::WorkTree;

use crate::checkout::is_a_guides_file;
use crate::retired;

const MARK: &str = "guides from-notes marked this line:";
const IN_A_HOME: &str = "a home directory path";
const EMAIL: &str = "an email address";
const MACHINE: &str = "this machine's name";
const NOBODYS_HOME: [&str; 5] = ["me", "runner", "user", "username", "you"];
const NAMES_MANY_MACHINES_HAVE: [&str; 8] = [
    "arch",
    "archlinux",
    "debian",
    "fedora",
    "localhost",
    "nixos",
    "raspberrypi",
    "ubuntu",
];
const NOBODYS_DOMAINS: [&str; 7] = [
    "example",
    "example.com",
    "example.net",
    "example.org",
    "invalid",
    "localhost",
    "test",
];
const SIGNS_IN_AS_EVERYONE: &str = "git";
const END_NO_DOMAIN: [&str; 9] = [
    "gif", "jpg", "mount", "png", "service", "slice", "socket", "svg", "timer",
];

static HOME: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?:^|[^\w./~-]|://|(?:^|[^\w./~-])-[A-Za-z])(?:/var)?(?:/home|/Users|(?i:[a-z]:[\\/]+Users))[\\/]+([\w.-]*\w)",
    )
    .ok()
});
static ADDRESS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"([A-Za-z0-9._%+-]+)@((?:[A-Za-z0-9-]+\.)+([A-Za-z]{2,}))\b").ok()
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StandIns {
    Count,
    ArePassedOver,
}

pub struct ThisMachine {
    home: Option<String>,
    names: Vec<String>,
}

impl ThisMachine {
    pub fn read() -> ThisMachine {
        let home = std::env::var("HOME").ok();
        ThisMachine::of(home.as_deref(), &os::machine_name())
    }

    fn of(home: Option<&str>, name: &str) -> ThisMachine {
        let home = home.map(|home| home.trim_end_matches('/'));
        let first = name.split('.').next().unwrap_or_default();
        ThisMachine {
            home: home.filter(|home| !home.is_empty()).map(str::to_owned),
            names: [name, first]
                .into_iter()
                .filter(|name| !name.is_empty())
                .map(str::to_lowercase)
                .collect(),
        }
    }

    fn is_named_in(&self, line: &str, stand_ins: StandIns) -> bool {
        let line = line.to_lowercase();
        self.names
            .iter()
            .filter(|name| {
                stand_ins == StandIns::Count || !NAMES_MANY_MACHINES_HAVE.contains(&name.as_str())
            })
            .any(|name| holds_whole(&line, name))
    }

    fn has_its_home_in(&self, line: &str) -> bool {
        self.home.as_ref().is_some_and(|home| {
            let as_claude_code_names_its_folder = lane::project_dir_name(Path::new(home));
            holds(line, home, may_come_before_a_path)
                || holds(
                    line,
                    &as_claude_code_names_its_folder,
                    may_come_before_a_folder_name,
                )
        })
    }

    pub fn marked(&self, line: &str, comment: impl Fn(&str) -> String) -> Option<String> {
        let found = held_in(line, Some(self), StandIns::Count);
        (!found.is_empty()).then(|| {
            format!(
                "{line} {}",
                comment(&format!("{MARK} {}", found.join(", ")))
            )
        })
    }
}

fn holds_whole(text: &str, word: &str) -> bool {
    holds(text, word, |before| {
        !before.ends_with(char::is_alphanumeric)
    })
}

fn holds(text: &str, word: &str, may_come_before: impl Fn(&str) -> bool) -> bool {
    text.match_indices(word).any(|(at, _)| {
        may_come_before(&text[..at]) && !text[at + word.len()..].starts_with(char::is_alphanumeric)
    })
}

fn may_come_before_a_path(before: &str) -> bool {
    !before.ends_with(char::is_alphanumeric) || ends_with_a_flag_of_one_letter(before)
}

fn ends_with_a_flag_of_one_letter(text: &str) -> bool {
    text.strip_suffix(|letter: char| letter.is_ascii_alphabetic())
        .and_then(|text| text.strip_suffix('-'))
        .is_some_and(|before| {
            !before.ends_with(|it: char| it.is_alphanumeric() || "_./~-".contains(it))
        })
}

fn may_come_before_a_folder_name(before: &str) -> bool {
    before.is_empty()
        || before.ends_with(|it: char| it.is_whitespace() || matches!(it, '/' | '"' | '\'' | '`'))
}

fn held_in(line: &str, here: Option<&ThisMachine>, stand_ins: StandIns) -> Vec<&'static str> {
    let is_ones_home = |name: &str| {
        stand_ins == StandIns::Count || !NOBODYS_HOME.contains(&name.to_lowercase().as_str())
    };
    let holds_a_home = HOME.iter().any(|home| {
        home.captures_iter(line)
            .any(|found| is_ones_home(&found[1]))
    });
    let holds_an_address = ADDRESS.iter().any(|address| {
        address.captures_iter(line).any(|found| {
            &found[1] != SIGNS_IN_AS_EVERYONE
                && !END_NO_DOMAIN.contains(&&found[3])
                && (stand_ins == StandIns::Count || !is_nobodys(&found[2]))
        })
    });
    let holds = [
        (
            holds_a_home || here.is_some_and(|here| here.has_its_home_in(line)),
            IN_A_HOME,
        ),
        (holds_an_address, EMAIL),
        (
            here.is_some_and(|here| here.is_named_in(line, stand_ins)),
            MACHINE,
        ),
    ];
    holds
        .into_iter()
        .filter_map(|(holds, what)| holds.then_some(what))
        .collect()
}

fn is_nobodys(domain: &str) -> bool {
    let domain = domain.to_lowercase();
    NOBODYS_DOMAINS.iter().any(|nobodys| {
        domain
            .strip_suffix(nobodys)
            .is_some_and(|before| before.is_empty() || before.ends_with('.'))
    })
}

pub fn faults(tree: &WorkTree, files: &[PathBuf]) -> anyhow::Result<Vec<String>> {
    let committed = tree
        .git(
            &["ls-tree", "-r", "-z", "--name-only", "--full-tree", "HEAD"],
            None,
            None,
        )
        .unwrap_or_default();
    let committed: BTreeSet<&[u8]> = committed.split(|byte| *byte == 0).collect();
    let here = ThisMachine::read();
    let mut faults = Vec::new();
    let is_for_everyone = |file: &Path| is_a_guides_file(file) || file == retired::file();
    for file in files.iter().filter(|file| is_for_everyone(file)) {
        let bytes = std::fs::read(tree.folder().join(file))
            .with_context(|| format!("cannot read {}", file.display()))?;
        let is_new = !committed.contains(file.as_os_str().as_encoded_bytes());
        let here = is_new.then_some(&here);
        let found = in_a_guide(file, &String::from_utf8_lossy(&bytes), here);
        faults.extend(
            found
                .iter()
                .map(|fault| format!("{}: {fault}", file.display())),
        );
    }
    Ok(faults)
}

fn in_a_guide(file: &Path, text: &str, here: Option<&ThisMachine>) -> Vec<String> {
    let name = file.file_stem().unwrap_or_default().to_string_lossy();
    let is_named_for_it = here.is_some_and(|here| here.is_named_in(&name, StandIns::ArePassedOver));
    let of_its_name = is_named_for_it.then(|| {
        format!("its file is called by {MACHINE}, and everyone who has the repository reads it: rename the file")
    });
    let of_its_lines = text.lines().zip(1..).filter_map(|(line, number)| {
        if let Some((_, what)) = line.split_once(MARK) {
            let what = what.trim_end_matches("-->").trim();
            return Some(format!(
                "line {number} is marked as holding {what}: say it without that, or take the line out, and then remove the mark"
            ));
        }
        let found = held_in(line, here, StandIns::ArePassedOver);
        (!found.is_empty()).then(|| {
            format!(
                "line {number} holds {}, and everyone who has the repository reads it: say it without that, such as ~ for a home directory, or take the line out",
                found.join(" and ")
            )
        })
    });
    of_its_name.into_iter().chain(of_its_lines).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here() -> ThisMachine {
        ThisMachine::of(Some("/data/people/ann"), "Den.lan")
    }

    #[test]
    fn each_kind_of_private_text_is_found_and_what_only_looks_like_it_is_not() {
        for (line, found) in [
            ("See /home/ann/x.", vec![IN_A_HOME]),
            ("`/Users/ann`", vec![IN_A_HOME]),
            ("file:///home/ann/x", vec![IN_A_HOME]),
            ("/var/home/ann", vec![IN_A_HOME]),
            (r"C:\Users\ann\x", vec![IN_A_HOME]),
            ("in /data/people/ann/x", vec![IN_A_HOME]),
            ("projects/-data-people-ann-repo", vec![IN_A_HOME]),
            ("cc -L/home/ann/lib", vec![IN_A_HOME]),
            ("`-I/Users/ann/include`", vec![IN_A_HOME]),
            (r"cl -Ic:\users\ann\include", vec![IN_A_HOME]),
            ("cc -L/data/people/ann/lib", vec![IN_A_HOME]),
            ("${DIR:-/data/people/ann}", vec![IN_A_HOME]),
            ("Ask ann@mail.example.co, on den.", vec![EMAIL, MACHINE]),
            ("on den.lan", vec![MACHINE]),
            ("den-tmp fills up", vec![MACHINE]),
            ("a garden, sudden", vec![]),
            ("web/home/page.tsx and ~/x", vec![]),
            ("web-a/home/page.tsx and a/-b/home/page.tsx", vec![]),
            ("backup-a/data/people/ann", vec![]),
            ("`GET /users/search` and the route /users/profile", vec![]),
            ("https://a.example/home/page", vec![]),
            ("git@github.com:a/b", vec![]),
            ("user@1000.service, icon@2x.png, a@1.2.3", vec![]),
        ] {
            assert_eq!(
                held_in(line, Some(&here()), StandIns::Count),
                found,
                "{line}"
            );
        }
    }

    #[test]
    fn a_short_home_is_found_as_a_path_and_as_a_folder_but_not_in_a_flag() {
        let root = ThisMachine::of(Some("/root"), "den");
        for (line, found) in [
            ("in /root/x", vec![IN_A_HOME]),
            ("cc -I/root/include", vec![IN_A_HOME]),
            ("~/.claude/projects/-root-repo", vec![IN_A_HOME]),
            ("`-root-repo`", vec![IN_A_HOME]),
            ("Run `git log --root`", vec![]),
            ("cargo install --root DIR", vec![]),
            ("web/root/x", vec![]),
        ] {
            assert_eq!(held_in(line, Some(&root), StandIns::Count), found, "{line}");
        }
    }

    #[test]
    fn a_guide_may_hold_a_stand_in_but_not_a_marked_line() {
        let file = Path::new("guides/greet.md");
        let stand_ins = "/home/user/x and a@example.com and b@c.test on fedora";
        let fedora = ThisMachine::of(None, "fedora");
        assert_eq!(in_a_guide(file, stand_ins, Some(&fedora)), [""; 0]);
        let marked = fedora
            .marked(stand_ins, |mark| format!("<!-- {mark} -->"))
            .unwrap();
        assert_eq!(
            in_a_guide(file, &marked, Some(&fedora)),
            [format!(
                "line 1 is marked as holding {IN_A_HOME}, {EMAIL}, {MACHINE}: say it without that, or take the line out, and then remove the mark"
            )]
        );
    }

    #[test]
    fn only_a_guide_no_commit_has_is_held_against_this_machines_own_name() {
        let file = Path::new("guides/den-tmp.md");
        assert_eq!(in_a_guide(file, "On den.\n", Some(&here())).len(), 2);
        assert_eq!(in_a_guide(file, "On den.\n", None), [""; 0]);
        assert_eq!(in_a_guide(file, "In /home/ann.\n", None).len(), 1);
    }
}
