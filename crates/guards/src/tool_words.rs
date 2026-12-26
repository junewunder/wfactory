use std::borrow::Cow;

use wf::report::shell::Ran;

const ENDS_THE_FLAGS: &str = "--";
const TAKES_THE_NEXT_WORD_OF_PYTHON: &str = "--check-hash-based-pycs";
const PYTHON: &str = "python";
const DRY_RUN: &str = "--dry-run";
const SAYS_NO: &str = "false";

pub struct Tool {
    pub program: &'static str,
    pub take_the_next_word: &'static [&'static str],
    pub only_show: &'static [&'static str],
}

pub const NPM: Tool = Tool {
    program: "npm",
    take_the_next_word: &[
        "-C",
        "-w",
        "--access",
        "--cache",
        "--location",
        "--loglevel",
        "--otp",
        "--prefix",
        "--provenance-file",
        "--registry",
        "--scope",
        "--tag",
        "--userconfig",
        "--workspace",
    ],
    only_show: &[DRY_RUN, "--help", "-h"],
};
pub const CARGO: Tool = Tool {
    program: "cargo",
    take_the_next_word: &[
        "-C",
        "-F",
        "-Z",
        "-j",
        "-p",
        "--bin",
        "--branch",
        "--color",
        "--config",
        "--example",
        "--exclude",
        "--features",
        "--git",
        "--index",
        "--jobs",
        "--manifest-path",
        "--package",
        "--path",
        "--profile",
        "--registry",
        "--rev",
        "--root",
        "--tag",
        "--target",
        "--target-dir",
        "--token",
        "--version",
    ],
    only_show: &[DRY_RUN, "-n", "--help", "-h"],
};
pub const UV: Tool = Tool {
    program: "uv",
    take_the_next_word: &[
        "-C",
        "-P",
        "-b",
        "-c",
        "-f",
        "-i",
        "-p",
        "-t",
        "-u",
        "-w",
        "--allow-insecure-host",
        "--build-constraints",
        "--cache-dir",
        "--check-url",
        "--color",
        "--config-file",
        "--config-setting",
        "--config-settings-package",
        "--constraints",
        "--default-index",
        "--directory",
        "--env-file",
        "--exclude-newer",
        "--exclude-newer-package",
        "--extra",
        "--extra-index-url",
        "--find-links",
        "--fork-strategy",
        "--from",
        "--group",
        "--index",
        "--index-strategy",
        "--index-url",
        "--keyring-provider",
        "--link-mode",
        "--no-binary-package",
        "--no-build-isolation-package",
        "--no-build-package",
        "--no-editable-package",
        "--no-extra",
        "--no-group",
        "--no-sources-package",
        "--only-group",
        "--overrides",
        "--package",
        "--password",
        "--prerelease",
        "--prerelease-package",
        "--project",
        "--publish-url",
        "--python",
        "--python-platform",
        "--refresh-package",
        "--reinstall-package",
        "--resolution",
        "--token",
        "--torch-backend",
        "--trusted-publishing",
        "--upgrade-group",
        "--upgrade-package",
        "--username",
        "--with",
        "--with-editable",
        "--with-requirements",
    ],
    only_show: &[DRY_RUN, "--help", "-h"],
};
#[derive(Default)]
pub struct Words<'a> {
    pub operands: Vec<&'a str>,
    flags: Vec<(Cow<'a, str>, Option<&'a str>)>,
}

impl<'a> Words<'a> {
    pub fn of(tool: &Tool, args: &'a [String]) -> Words<'a> {
        let mut words = Words::default();
        let mut rest = args.iter().map(String::as_str);
        while let Some(word) = rest.next() {
            if word == ENDS_THE_FLAGS {
                words.operands.extend(rest.by_ref());
            } else if word.starts_with("--") {
                let (name, mut value) = match word.split_once('=') {
                    Some((name, value)) => (name, Some(value)),
                    None => (word, None),
                };
                if value.is_none() && tool.take_the_next_word.contains(&name) {
                    value = rest.next();
                }
                words.flags.push((Cow::Borrowed(name), value));
            } else if word.len() > 1 && word.starts_with('-') {
                words.read_letters(tool, word, &mut rest);
            } else {
                words.operands.push(word);
            }
        }
        words
    }

    fn read_letters(
        &mut self,
        tool: &Tool,
        word: &'a str,
        rest: &mut impl Iterator<Item = &'a str>,
    ) {
        for (at, letter) in word.char_indices().skip(1) {
            let after = &word[at + letter.len_utf8()..];
            let flag = format!("-{letter}");
            if tool.take_the_next_word.contains(&flag.as_str()) {
                let value = if after.is_empty() {
                    rest.next()
                } else {
                    Some(after.trim_start_matches('='))
                };
                self.flags.push((Cow::Owned(flag), value));
                return;
            }
            self.flags.push((Cow::Owned(flag), None));
        }
    }

    pub fn only_shows(&self, tool: &Tool) -> bool {
        tool.only_show.iter().any(|flag| self.is_on(flag))
    }

    pub fn operands_after_a_toolchain(&self) -> &[&'a str] {
        match self.operands.as_slice() {
            [toolchain, rest @ ..] if toolchain.starts_with('+') => rest,
            operands => operands,
        }
    }

    pub fn is_on(&self, flag: &str) -> bool {
        self.flags
            .iter()
            .rev()
            .find(|(name, _)| *name == flag)
            .is_some_and(|(_, value)| *value != Some(SAYS_NO))
    }

    pub fn values(&self, flags: &[&str]) -> impl Iterator<Item = &'a str> {
        self.flags
            .iter()
            .filter(|(name, _)| flags.contains(&name.as_ref()))
            .filter_map(|(_, value)| *value)
    }
}

pub fn behind_python(ran: &Ran) -> (&str, &[String]) {
    ran.program
        .starts_with(PYTHON)
        .then(|| module_run_with(&ran.args))
        .flatten()
        .unwrap_or((&ran.program, &ran.args))
}

fn module_run_with(args: &[String]) -> Option<(&str, &[String])> {
    let mut rest = args;
    loop {
        let (option, after) = rest.split_first()?;
        rest = after;
        if option == TAKES_THE_NEXT_WORD_OF_PYTHON {
            rest = rest.get(1..)?;
        } else if option.starts_with("--") && option != ENDS_THE_FLAGS {
            continue;
        } else {
            let letters = option
                .strip_prefix('-')
                .filter(|_| option != ENDS_THE_FLAGS)?;
            let Some(at) = letters.find(['c', 'm', 'W', 'X']) else {
                if letters.is_empty() {
                    return None;
                }
                continue;
            };
            let (letter, attached) = letters[at..].split_at(1);
            match (letter, attached) {
                ("c", _) => return None,
                ("m", "") => {
                    let (module, args) = rest.split_first()?;
                    return Some((module, args));
                }
                ("m", module) => return Some((module, rest)),
                (_, "") => rest = rest.get(1..)?,
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use wf::report::shell::everything_ran_from;

    use super::behind_python;

    #[test]
    fn a_module_is_found_behind_the_options_of_python() {
        for (command, program, args) in [
            ("python3 -m pip install x", "pip", vec!["install", "x"]),
            ("python3 -I -m pip install", "pip", vec!["install"]),
            ("python -Im pip install", "pip", vec!["install"]),
            ("python -mpip install", "pip", vec!["install"]),
            ("python3 -W ignore -X dev -u -m pip", "pip", vec![]),
            ("python3 -Wignore -m pip", "pip", vec![]),
            (
                "python3 --check-hash-based-pycs always -m pip",
                "pip",
                vec![],
            ),
            ("python3 a.py -m pip", "python3", vec!["a.py", "-m", "pip"]),
            (
                "python3 -c a -m pip",
                "python3",
                vec!["-c", "a", "-m", "pip"],
            ),
            ("python3 - -m pip", "python3", vec!["-", "-m", "pip"]),
            ("python3 -m", "python3", vec!["-m"]),
            ("node -m pip", "node", vec!["-m", "pip"]),
        ] {
            let ran = everything_ran_from(command, Path::new("/"));
            let (found, given) = behind_python(&ran[0].ran);
            assert_eq!(
                (found, given),
                (
                    program,
                    &args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>()[..]
                ),
                "{command}"
            );
        }
    }
}
