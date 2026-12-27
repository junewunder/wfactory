const PACKAGE_MANAGER: &[&str] = &[
    "-C",
    "--prefix",
    "--cwd",
    "--dir",
    "--filter",
    "-w",
    "--workspace",
    "--loglevel",
    "--reporter",
    "--registry",
    "--userconfig",
    "--cache",
    "--cache-folder",
    "--config",
    "--env-file",
    "--mutex",
    "--network-timeout",
    "--otp",
    "--tag",
    "--access",
];
const TAKE_A_VALUE: &[(&[&str], &[&str])] = &[
    (&["npm", "pnpm", "yarn", "bun"], PACKAGE_MANAGER),
    (
        &["npm-run-all", "npm-run-all2", "run-s", "run-p"],
        &["--max-parallel", "--npm-path"],
    ),
    (
        &["concurrently"],
        &[
            "-n",
            "--names",
            "--name-separator",
            "-c",
            "--prefix-colors",
            "-p",
            "--prefix",
            "-l",
            "--prefix-length",
            "-t",
            "--timestamp-format",
            "-m",
            "--max-processes",
            "-s",
            "--success",
            "--hide",
            "--kill-signal",
            "--ks",
            "--kill-timeout",
            "--restart-tries",
            "--restart-after",
            "--default-input-target",
            "--teardown",
        ],
    ),
    (
        &["turbo"],
        &[
            "-F",
            "--filter",
            "--cwd",
            "--concurrency",
            "--cache",
            "--cache-dir",
            "--cache-workers",
            "--env-mode",
            "--global-deps",
            "--log-order",
            "--log-prefix",
            "--output-logs",
            "--api",
            "--team",
            "--token",
            "--ui",
        ],
    ),
    (&["lerna"], &["--scope", "--ignore", "--concurrency"]),
    (
        &["nx"],
        &[
            "-t",
            "--target",
            "--targets",
            "-p",
            "--projects",
            "-c",
            "--configuration",
            "--exclude",
            "--runner",
            "--output-style",
            "--base",
            "--head",
            "--files",
        ],
    ),
    (
        &["make", "gmake"],
        &[
            "-C",
            "--directory",
            "-f",
            "--file",
            "--makefile",
            "-I",
            "--include-dir",
            "-o",
            "--old-file",
            "--assume-old",
            "-W",
            "--what-if",
            "--new-file",
            "--assume-new",
            "-E",
            "--eval",
        ],
    ),
    (
        &["just"],
        &[
            "-f",
            "--justfile",
            "-d",
            "--working-directory",
            "--shell",
            "--shell-arg",
            "-E",
            "--dotenv-path",
            "--dotenv-filename",
            "--color",
            "--command-color",
            "--chooser",
            "--dump-format",
            "--list-heading",
            "--list-prefix",
            "--set",
            "--tempdir",
            "--timestamp-format",
        ],
    ),
    (
        &["cargo"],
        &[
            "-C",
            "-F",
            "--features",
            "-Z",
            "-j",
            "--jobs",
            "-p",
            "--package",
            "--exclude",
            "--bin",
            "--example",
            "--test",
            "--bench",
            "--color",
            "--config",
            "--manifest-path",
            "--message-format",
            "--profile",
            "--target",
            "--target-dir",
        ],
    ),
    (
        &["git"],
        &["-C", "-c", "--git-dir", "--work-tree", "--namespace"],
    ),
    (
        &["kubectl"],
        &[
            "-n",
            "--namespace",
            "-f",
            "--filename",
            "-l",
            "--selector",
            "-o",
            "--output",
            "-s",
            "--server",
            "--as",
            "--cluster",
            "--context",
            "--kubeconfig",
            "--token",
            "--user",
        ],
    ),
    (
        &["rsync"],
        &[
            "-e",
            "--rsh",
            "-f",
            "--filter",
            "-B",
            "-M",
            "-T",
            "--exclude",
            "--include",
        ],
    ),
    (
        &["sh", "bash", "zsh", "dash"],
        &["-o", "-O", "--rcfile", "--init-file"],
    ),
    (&["python", "python2", "python3"], &["-c", "-W", "-X"]),
    (
        &["node"],
        &[
            "-r",
            "--require",
            "--import",
            "--loader",
            "--experimental-loader",
            "-C",
            "--conditions",
            "-e",
            "--eval",
            "-p",
            "--print",
            "--env-file",
            "--env-file-if-exists",
            "--input-type",
            "--test-concurrency",
            "--test-isolation",
            "--test-name-pattern",
            "--test-reporter",
            "--test-reporter-destination",
            "--test-shard",
            "--test-skip-pattern",
            "--test-timeout",
            "--title",
            "--watch-path",
        ],
    ),
    (
        &["tsx", "ts-node"],
        &[
            "-r",
            "--require",
            "--import",
            "--loader",
            "-P",
            "--project",
            "--tsconfig",
            "-O",
            "-e",
            "--eval",
            "-p",
            "--print",
            "--env-file",
        ],
    ),
    (
        &["pytest"],
        &[
            "-c",
            "--config-file",
            "-k",
            "-m",
            "-n",
            "--numprocesses",
            "-o",
            "--override-ini",
            "-p",
            "-r",
            "-W",
            "--pythonwarnings",
            "--basetemp",
            "--color",
            "--confcutdir",
            "--cov-config",
            "--cov-fail-under",
            "--cov-report",
            "--deselect",
            "--dist",
            "--durations",
            "--ignore",
            "--ignore-glob",
            "--import-mode",
            "--junit-xml",
            "--junitxml",
            "--log-file",
            "--log-level",
            "--maxfail",
            "--rootdir",
            "--tb",
            "--timeout",
        ],
    ),
    (
        &["unittest"],
        &[
            "-k",
            "-p",
            "--pattern",
            "-s",
            "--start-directory",
            "-t",
            "--top-level-directory",
            "--durations",
        ],
    ),
    (
        &["gotestsum"],
        &[
            "-f",
            "--format",
            "--format-icons",
            "--hide-summary",
            "--jsonfile",
            "--jsonfile-timing-events",
            "--junitfile",
            "--junitfile-project-name",
            "--junitfile-testcase-classname",
            "--junitfile-testsuite-name",
            "--max-fails",
            "--no-summary",
            "--packages",
            "--post-run-command",
            "--rerun-fails-max-failures",
            "--rerun-fails-report",
        ],
    ),
    (&["deno"], &["-c", "--config", "--import-map"]),
    (&["ruby"], &["-r", "-I", "-e", "-C", "-E"]),
    (&["perl"], &["-I", "-e", "-E"]),
    (&["php"], &["-c", "-d", "-r"]),
];
const TAKE_A_VALUE_THAT_IS_NO_OPTION: &[(&[&str], &[&str])] =
    &[(&["nx"], &["--parallel"]), (&["lerna"], &["--since"])];
const TAKE_ONLY_A_JOINED_VALUE: &[(&[&str], &[&str])] = &[
    (&["make", "gmake"], &["-O"]),
    (&["git"], &["-o"]),
    (&["ruby"], &["-F", "-K", "-T", "-W", "-i", "-x"]),
    (&["perl"], &["-D", "-F", "-M", "-i", "-m", "-x"]),
];
const ANY_OTHER_PROGRAM: &[&str] = &[
    "-C",
    "--cwd",
    "--dir",
    "--prefix",
    "--directory",
    "--manifest-path",
    "--namespace",
    "--file",
    "--project",
    "--profile",
    "--region",
    "--context",
    "--filter",
    "--require",
    "--import",
    "--loader",
    "--package",
    "--config",
    "--env-file",
];

pub fn row_for(
    table: &[(&[&str], &'static [&'static str])],
    program: &str,
) -> Option<&'static [&'static str]> {
    table
        .iter()
        .find(|(programs, _)| programs.contains(&program))
        .map(|(_, options)| *options)
}

#[derive(Debug, Clone, Copy)]
pub struct Takes {
    a_value: &'static [&'static str],
    a_value_that_is_no_option: &'static [&'static str],
    only_a_joined_value: &'static [&'static str],
}

impl Takes {
    pub fn a_value(options: &'static [&'static str]) -> Takes {
        Takes {
            a_value: options,
            a_value_that_is_no_option: &[],
            only_a_joined_value: &[],
        }
    }

    pub fn by(program: &str) -> Takes {
        Takes {
            a_value: row_for(TAKE_A_VALUE, program).unwrap_or(ANY_OTHER_PROGRAM),
            a_value_that_is_no_option: row_for(TAKE_A_VALUE_THAT_IS_NO_OPTION, program)
                .unwrap_or_default(),
            only_a_joined_value: row_for(TAKE_ONLY_A_JOINED_VALUE, program).unwrap_or_default(),
        }
    }

    pub fn the_next_word(self, option: &str, next: Option<&str>) -> bool {
        self.a_value.contains(&option)
            || (self.a_value_that_is_no_option.contains(&option)
                && next.is_some_and(|next| !next.starts_with('-')))
    }
}

#[derive(Debug, Default)]
pub struct Options<'a>(Vec<(String, Option<&'a str>)>);

impl<'a> Options<'a> {
    pub fn has(&self, wanted: &[&str]) -> bool {
        self.0
            .iter()
            .any(|(flag, _)| wanted.contains(&flag.as_str()))
    }

    pub fn only(&self, flags: &[&str]) -> bool {
        self.0
            .iter()
            .all(|(flag, _)| flags.contains(&flag.as_str()))
    }

    pub fn value(&self, wanted: &[&str]) -> Option<&'a str> {
        self.0
            .iter()
            .find(|(flag, _)| wanted.contains(&flag.as_str()))
            .and_then(|(_, value)| *value)
    }

    pub fn every_value(&self, wanted: &str) -> impl Iterator<Item = &'a str> {
        self.0
            .iter()
            .filter(move |(flag, _)| flag == wanted)
            .filter_map(|(_, value)| *value)
    }

    fn past_one(&mut self, words: &'a [String], takes: Takes) -> Option<&'a [String]> {
        let (first, after) = words.split_first()?;
        if !first.starts_with('-') || first == "-" || first == "--" {
            return None;
        }
        let next = after.first().map(String::as_str);
        let past_the_next = after.get(1..).unwrap_or(&[]);
        if let Some((flag, value)) = first.split_once('=') {
            self.0.push((flag.to_owned(), Some(value)));
            return Some(after);
        }
        if takes.the_next_word(first, next) {
            self.0.push((first.clone(), next));
            return Some(past_the_next);
        }
        if first.starts_with("--") {
            self.0.push((first.clone(), None));
            return Some(after);
        }
        for (at, letter) in first.char_indices().skip(1) {
            let flag = format!("-{letter}");
            let joined = &first[at + letter.len_utf8()..];
            let only_joined = takes.only_a_joined_value.contains(&flag.as_str());
            if only_joined && !joined.is_empty() {
                self.0.push((flag, Some(joined)));
                return Some(after);
            }
            if only_joined || !takes.a_value.contains(&flag.as_str()) {
                self.0.push((flag, None));
                continue;
            }
            if joined.is_empty() {
                self.0.push((flag, next));
                return Some(past_the_next);
            }
            self.0.push((flag, Some(joined)));
            return Some(after);
        }
        Some(after)
    }

    fn last_may_take_the_next_word(&self) -> bool {
        self.0
            .last()
            .is_some_and(|(flag, value)| value.is_none() && !flag.starts_with("--no-"))
    }
}

pub fn leading<'a>(words: &'a [String], takes: Takes) -> (Options<'a>, &'a [String]) {
    let mut options = Options::default();
    let mut rest = words;
    while let Some(after) = options.past_one(rest, takes) {
        rest = after;
    }
    if let [first, after @ ..] = rest
        && first == "--"
    {
        rest = after;
    }
    (options, rest)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Positional<'a> {
    pub word: &'a str,
    pub after_the_option: Option<&'a str>,
}

impl Positional<'_> {
    pub fn may_be_a_value(&self) -> bool {
        self.after_the_option.is_some()
    }
}

#[derive(Debug, Default)]
pub struct Arguments<'a> {
    pub options: Options<'a>,
    pub positionals: Vec<Positional<'a>>,
}

fn redirects_to(word: &str) -> Option<&str> {
    let operator = word.trim_start_matches(|c: char| c.is_ascii_digit() || c == '&');
    operator
        .starts_with(['>', '<'])
        .then(|| operator.trim_start_matches(['>', '<', '&', '|']))
}

fn past_a_redirection(words: &[String]) -> Option<&[String]> {
    let (first, after) = words.split_first()?;
    match redirects_to(first)? {
        "" => Some(after.get(1..).unwrap_or(&[])),
        _ => Some(after),
    }
}

pub fn without_redirections(words: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut rest = words;
    while let [word, after @ ..] = rest {
        rest = past_a_redirection(rest).unwrap_or_else(|| {
            kept.push(word.clone());
            after
        });
    }
    kept
}

impl<'a> Arguments<'a> {
    pub fn of(program: &str, words: &'a [String]) -> Arguments<'a> {
        let takes = Takes::by(program);
        let mut read = Arguments::default();
        let mut rest = words;
        let mut after_the_option = None;
        while let [word, after @ ..] = rest {
            if word == "--" {
                break;
            }
            if let Some(past) = read.options.past_one(rest, takes) {
                after_the_option = read
                    .options
                    .last_may_take_the_next_word()
                    .then_some(word.as_str());
                rest = past;
                continue;
            }
            if let Some(past) = past_a_redirection(rest) {
                rest = past;
            } else {
                rest = after;
                if !word.starts_with(['+', '-']) {
                    read.positionals.push(Positional {
                        word,
                        after_the_option,
                    });
                }
            }
            after_the_option = None;
        }
        read
    }

    pub fn words(&self) -> Vec<&'a str> {
        self.positionals.iter().map(|given| given.word).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::Arguments;

    #[test]
    fn an_option_takes_the_next_word_only_for_a_program_that_reads_it_so() {
        let table: [(&str, &str, &[&str]); 13] = [
            ("make", "-r -C native test", &["test"]),
            ("make", "-skC native test", &["test"]),
            ("make", "-Cnative test", &["test"]),
            ("make", "-r test > log 2>&1 2>/dev/null", &["test"]),
            ("make", "-j4 -Oline test", &["test"]),
            ("make", "-O test", &["test"]),
            ("nx", "affected --parallel 3 lint", &["affected", "lint"]),
            ("nx", "affected --parallel -t lint", &["affected"]),
            ("perl", "-Mstrict -c x.pl", &["x.pl"]),
            ("run-p", "-c deploy lint", &["deploy", "lint"]),
            ("concurrently", "-kn a,b x y", &["x", "y"]),
            ("cargo", "+nightly -p a test -- b", &["test"]),
            ("node", "-r x server.js", &["server.js"]),
        ];
        for (program, text, positionals) in table {
            let words: Vec<String> = text.split(' ').map(str::to_owned).collect();
            assert_eq!(
                Arguments::of(program, &words).words(),
                positionals,
                "{program} {text}"
            );
        }
    }
}
