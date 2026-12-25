use std::path::Path;

use os::Os;

pub fn warn_about_older_wf() {
    let Some(ran) = os::version_on_path("wf") else {
        return;
    };
    let schema = store::SCHEMA_VERSION;
    let reason = if ran.succeeded() {
        let Some(supported) = ran
            .stdout
            .trim()
            .strip_prefix("wf wfactory ")
            .and_then(crate::cli::schema_in)
        else {
            return;
        };
        if supported >= schema {
            return;
        }
        format!(
            "wf on the PATH understands store schema {supported} and cannot open schema {schema}"
        )
    } else if ran.stderr.contains("unexpected argument '--version'") {
        format!("wf on the PATH does not report its version and may not open store schema {schema}")
    } else {
        return;
    };
    let install = store::install_wf(store::wfactory_rev());
    tracing::warn!(name: "up.older_wf", "{reason}. Upgrade wf with\n{install}\n");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Starting {
    Run,
    LaneByHand,
}

impl Starting {
    fn command(self) -> &'static str {
        match self {
            Starting::Run => "up",
            Starting::LaneByHand => "lane",
        }
    }

    fn did_nothing(self) -> &'static str {
        match self {
            Starting::Run => "up started nothing",
            Starting::LaneByHand => "the lane claimed nothing",
        }
    }

    fn path_searched(self) -> &'static str {
        match self {
            Starting::Run => "the PATH the keeper gets",
            Starting::LaneByHand => "the PATH the lane's sessions get",
        }
    }
}

pub fn unrunnable_requirement(
    starting: Starting,
    program: &str,
    path: Option<&str>,
) -> Option<String> {
    let shown_path = path.unwrap_or("<unset>");
    let (command, did_nothing, searched) = (
        starting.command(),
        starting.did_nothing(),
        starting.path_searched(),
    );
    Some(match os::find_program(Path::new(program), path) {
        os::FoundProgram::Runnable => return None,
        os::FoundProgram::NotExecutable(found) => format!(
            "{did_nothing}: the factory requires {program}, and {} on {searched} ({shown_path}) is not executable. Run chmod +x {}, or put an executable {program} earlier on that PATH",
            found.display(),
            found.display()
        ),
        os::FoundProgram::Nowhere => format!(
            "{did_nothing}: the factory requires {program}, and no executable {program} is on {searched} ({shown_path}). Run {command} from a shell whose PATH has it, such as a login shell, or give the factory .env(\"PATH\", ...) with the directory that holds {program}"
        ),
    })
}

pub fn missing_github_sign_in(host: &str) -> String {
    format!(
        "up started nothing: the factory's lanes work with GitHub, and gh holds no sign-in for {host} that they can use. Run gh auth login --hostname {host}, then up again. A GH_TOKEN set only in this shell does not reach the lanes"
    )
}

pub fn no_manager(os: &dyn Os) -> Option<String> {
    no_manager_for(os, "up", "started nothing", "keep the run")
}

pub fn no_manager_for(os: &dyn Os, command: &str, did: &str, would: &str) -> Option<String> {
    let os::Unreachable { why, .. } = os.manager_answers().err()?;
    Some(format!(
        "{command} {did}: the user service manager that would {would} did not answer ({why}). A shell from su or cron has none: log in as this user through ssh or a console and run {command} there, or run loginctl enable-linger for this user and set XDG_RUNTIME_DIR=/run/user/$(id -u)"
    ))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::Starting;

    fn unrunnable_requirement(program: &str, path: Option<&str>) -> Option<String> {
        super::unrunnable_requirement(Starting::Run, program, path)
    }

    #[test]
    fn a_required_command_counts_only_as_an_executable_file_on_the_path_given() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty");
        let plain = dir.path().join("plain");
        let runnable = dir.path().join("runnable");
        for made in [&empty, &plain, &runnable] {
            std::fs::create_dir_all(made).unwrap();
        }
        std::fs::create_dir_all(plain.join("worker-dir")).unwrap();
        os::write_program_with_mode(plain.join("fake-worker"), "#!/bin/sh\n", 0o644).unwrap();
        os::write_program(runnable.join("fake-worker"), "#!/bin/sh\n").unwrap();
        let path = |dirs: &[&Path]| {
            dirs.iter()
                .map(|dir| dir.display().to_string())
                .collect::<Vec<_>>()
                .join(":")
        };

        let missing = unrunnable_requirement("fake-worker", Some(&path(&[&empty])));
        let missing = missing.expect("nothing on the path runs fake-worker");
        assert!(
            missing.contains("fake-worker") && missing.contains(".env(\"PATH\""),
            "{missing}"
        );
        assert!(unrunnable_requirement("fake-worker", None).is_some());
        assert!(unrunnable_requirement("worker-dir", Some(&path(&[&plain]))).is_some());

        let unexecutable = unrunnable_requirement("fake-worker", Some(&path(&[&plain])))
            .expect("a file without execute permission does not run");
        assert!(
            unexecutable.contains(&format!("chmod +x {}", plain.join("fake-worker").display())),
            "{unexecutable}"
        );

        assert_eq!(
            unrunnable_requirement("fake-worker", Some(&path(&[&plain, &runnable]))),
            None
        );
        assert_eq!(
            unrunnable_requirement(&runnable.join("fake-worker").to_string_lossy(), Some("")),
            None
        );
        assert!(
            unrunnable_requirement(&plain.join("fake-worker").to_string_lossy(), None).is_some()
        );
    }
}
