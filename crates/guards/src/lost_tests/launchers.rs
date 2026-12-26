struct Launcher {
    program: &'static str,
    goes_on: &'static [&'static str],
    takes_a_value: &'static [&'static str],
}

const RUNS_A_MODULE: [&str; 2] = ["-m", "--module"];
const RUNS_PYTHON: [&str; 2] = ["uv", "uvx"];
const LAUNCHERS: [Launcher; 13] = [
    Launcher {
        program: "bun",
        goes_on: &["run", "x"],
        takes_a_value: &["--filter", "-F", "--cwd", "--env-file", "--preload", "-r"],
    },
    Launcher {
        program: "bunx",
        goes_on: &[],
        takes_a_value: &["--package", "-p"],
    },
    Launcher {
        program: "hatch",
        goes_on: &["run"],
        takes_a_value: &["--env", "-e", "--project", "-p"],
    },
    Launcher {
        program: "npm",
        goes_on: &["exec", "run", "run-script", "x"],
        takes_a_value: &[
            "--loglevel",
            "--package",
            "--prefix",
            "--workspace",
            "-C",
            "-w",
        ],
    },
    Launcher {
        program: "npx",
        goes_on: &[],
        takes_a_value: &[
            "--call",
            "--package",
            "--prefix",
            "--workspace",
            "-c",
            "-p",
            "-w",
        ],
    },
    Launcher {
        program: "pdm",
        goes_on: &["run"],
        takes_a_value: &["--project", "-p"],
    },
    Launcher {
        program: "pipenv",
        goes_on: &["run"],
        takes_a_value: &["--python"],
    },
    Launcher {
        program: "pipx",
        goes_on: &["run"],
        takes_a_value: &["--python", "--spec"],
    },
    Launcher {
        program: "pnpm",
        goes_on: &["dlx", "exec", "recursive", "run", "run-script"],
        takes_a_value: &[
            "--dir",
            "--filter",
            "--filter-prod",
            "--loglevel",
            "--package",
            "--reporter",
            "--workspace-concurrency",
            "-C",
            "-F",
        ],
    },
    Launcher {
        program: "poetry",
        goes_on: &["run"],
        takes_a_value: &["--directory", "--project", "-C", "-P"],
    },
    Launcher {
        program: "uv",
        goes_on: &["run", "tool"],
        takes_a_value: UV_TAKES_A_VALUE,
    },
    Launcher {
        program: "uvx",
        goes_on: &[],
        takes_a_value: UV_TAKES_A_VALUE,
    },
    Launcher {
        program: "yarn",
        goes_on: &["dlx", "exec", "foreach", "run", "workspaces"],
        takes_a_value: &[
            "--cwd",
            "--exclude",
            "--from",
            "--include",
            "--jobs",
            "--package",
            "-j",
            "-p",
            "workspace",
        ],
    },
];
const UV_TAKES_A_VALUE: &[&str] = &[
    "--allow-insecure-host",
    "--cache-dir",
    "--color",
    "--config-file",
    "--config-setting",
    "--default-index",
    "--directory",
    "--env-file",
    "--exclude-newer",
    "--extra",
    "--extra-index-url",
    "--find-links",
    "--from",
    "--group",
    "--index",
    "--index-strategy",
    "--index-url",
    "--link-mode",
    "--no-extra",
    "--no-group",
    "--only-group",
    "--package",
    "--prerelease",
    "--project",
    "--python",
    "--refresh-package",
    "--reinstall-package",
    "--resolution",
    "--upgrade-package",
    "--with",
    "--with-editable",
    "--with-requirements",
    "-C",
    "-P",
    "-f",
    "-i",
    "-p",
    "-w",
];

pub fn launched_by<'w, 'a>(program: &str, args: &'w [&'a str]) -> Option<&'w [&'a str]> {
    let launcher = LAUNCHERS
        .iter()
        .find(|launcher| launcher.program == program)?;
    let mut rest = args;
    while let Some((word, after)) = rest.split_first() {
        if RUNS_PYTHON.contains(&program) && RUNS_A_MODULE.contains(word) {
            return Some(&[]);
        }
        rest = if launcher.takes_a_value.contains(word) {
            after.get(1..).unwrap_or_default()
        } else if word.starts_with('-') || launcher.goes_on.contains(word) {
            after
        } else {
            break;
        };
    }
    Some(rest)
}
