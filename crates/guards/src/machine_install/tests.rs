use std::ffi::OsString;
use std::path::Path;

use wf::report::shell::everything_ran_from;

use super::places::{
    ProjectsPlaces, Surroundings, is_an_environment_pip_is_given, is_an_environments_program,
};
use super::words::{for_the_machine, projects_way};
use super::*;

fn found(command: &str, folder: &Path) -> Vec<Install> {
    let project = ProjectsPlaces::around(folder);
    everything_ran_from(command, folder)
        .iter()
        .filter_map(|found| for_the_machine(found, &project))
        .collect()
}

#[test]
fn a_root_counts_as_the_projects_when_it_lies_in_its_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".git/refs")).unwrap();
    std::fs::create_dir_all(repo.join("deep/er")).unwrap();
    for (root, is_for_the_machine) in [
        ("tools", false),
        ("../tools", false),
        ("../../tools", false),
        ("$(git rev-parse --show-toplevel)/tools", false),
        ("$PWD/tools", false),
        ("/usr/local", true),
        ("~/.cargo", true),
        ("$SOMEWHERE", true),
        ("$PWD/../../../../../../../../../../../../usr/local", true),
    ] {
        let command = format!("cargo install --root \"{root}\" x");
        let found = found(&command, &repo.join("deep/er"));
        assert_eq!(!found.is_empty(), is_for_the_machine, "{root}");
    }
    let from_outside = "cd /usr && cargo install --root local x";
    assert_eq!(found(from_outside, &repo).len(), 1);
}

#[test]
fn the_home_folder_and_the_persons_program_folders_are_no_project() {
    let home = std::env::home_dir().unwrap();
    let above = home.parent().unwrap().to_path_buf();
    for folder in [
        home.clone(),
        home.join(".local"),
        home.join(".cargo"),
        above,
    ] {
        for command in [
            "cargo install --root ~/.local x",
            "cargo install --root ~/.cargo x",
            "cargo install --root \"$HOME/.local\" x",
            "npm install --prefix ~/.local -g a",
            "pip install --target ~/.local/lib/a x",
        ] {
            let found = found(command, &folder);
            assert_eq!(found.len(), 1, "{command} in {}", folder.display());
        }
    }
    let kept_there = home.join(".local/share/an-example-project");
    assert_eq!(found("cargo install --root tools x", &kept_there), []);
    assert_eq!(
        found("cargo install --root ~/.local x", &kept_there).len(),
        1
    );
}

#[test]
fn a_program_belongs_to_an_environment_by_where_it_is_and_not_by_its_name() {
    for typed in [
        ".venv/bin/pip",
        "./.venv/bin/python",
        "/srv/a/.venv/bin/pip",
        "$VENV/bin/pip",
        ".venv/Scripts/pip",
        "bin/pip",
        "~/miniconda3/envs/a/bin/pip",
        "/opt/conda/envs/conda/bin/python",
        "/opt/homebrew/Caskroom/miniconda/base/envs/a/bin/pip",
    ] {
        assert!(is_an_environments_program(typed), "{typed}");
    }
    for typed in [
        "pip",
        "/bin/pip",
        "/usr/bin/pip3",
        "/usr/local/bin/pip",
        "/opt/homebrew/bin/pip3",
        "~/.local/bin/pip",
        "/home/a/.pyenv/shims/pip",
        "/home/a/.pyenv/versions/3.12.1/bin/pip",
        "$(brew --prefix)/bin/pip",
        "~/miniconda3/bin/pip",
        "~/anaconda3/bin/python",
        "/opt/conda/bin/pip",
        "/opt/miniconda3-24.1/bin/pip",
        "/opt/homebrew/Caskroom/miniconda/base/bin/pip",
    ] {
        assert!(!is_an_environments_program(typed), "{typed}");
    }
}

#[test]
fn the_python_given_to_pip_is_judged_by_where_it_lies() {
    for (python, is_an_environment) in [
        (".venv", true),
        (".venv/", true),
        (".venv/bin/python", true),
        ("/srv/a/.venv/bin/python3.12", true),
        ("python3", false),
        ("/usr/bin/python3", false),
        ("/usr", false),
        ("/", false),
        ("~/miniconda3", false),
        ("$(which python3)", false),
    ] {
        assert_eq!(
            is_an_environment_pip_is_given(python),
            is_an_environment,
            "{python}"
        );
    }
}

#[test]
fn an_active_environment_takes_only_a_pip_found_on_the_path() {
    let folder = Path::new("/an-example-checkout");
    for (command, goes_into_it) in [
        ("pip install x", true),
        ("python3 -m pip install x", true),
        ("/usr/bin/pip install x", false),
        ("sudo pip install x", false),
        ("sudo sh -c 'pip install x'", false),
        ("pip --python /usr/bin/python3 install x", false),
        ("conda activate base && pip install x", false),
        ("pipx install x", false),
        ("npm install -g x", false),
    ] {
        let found = found(command, folder);
        assert_eq!(
            found[0].goes_into_an_active_environment, goes_into_it,
            "{command}"
        );
    }
    let past_the_active_one = ". .venv/bin/activate && /usr/bin/pip install x";
    assert_eq!(found(past_the_active_one, folder).len(), 1);
}

#[test]
fn a_ci_run_and_a_container_are_no_persons_machine() {
    let around = |set: &[(&str, &str)], there: &str| {
        Surroundings::told_by(
            |name| {
                set.iter()
                    .find(|(known, _)| *known == name)
                    .map(|(_, value)| OsString::from(value))
            },
            |file| file == Path::new(there),
        )
    };
    let of_a_person = around(&[], "");
    assert!(of_a_person.are_a_persons_machine);
    assert!(!of_a_person.have_a_python_environment);
    assert!(around(&[("CI", "false")], "").are_a_persons_machine);
    for (set, there) in [
        (&[("CI", "true")][..], ""),
        (&[("CI", "1")], ""),
        (&[("GITHUB_ACTIONS", "true")], ""),
        (&[("container", "podman")], ""),
        (&[], "/.dockerenv"),
        (&[], "/run/.containerenv"),
    ] {
        assert!(
            !around(set, there).are_a_persons_machine,
            "{set:?} {there:?}"
        );
    }
    for (name, value, is_active) in [
        ("VIRTUAL_ENV", "/a/.venv", true),
        ("CONDA_DEFAULT_ENV", "a", true),
        ("CONDA_DEFAULT_ENV", "base", false),
        ("CONDA_DEFAULT_ENV", "", false),
        ("CONDA_DEFAULT_ENV", "conda", true),
        ("CONDA_DEFAULT_ENV", "/opt/conda", false),
        ("VIRTUAL_ENV", "/opt/conda", false),
        ("VIRTUAL_ENV", "", false),
    ] {
        let around = around(&[(name, value)], "");
        assert_eq!(
            around.have_a_python_environment, is_active,
            "{name}={value}"
        );
    }
}

#[test]
fn the_answer_names_the_repositorys_tools_file_only_where_it_lists_tools() {
    let dir = tempfile::tempdir().unwrap();
    let file = || {
        let project = ProjectsPlaces::around(dir.path());
        projects_way(Kind::System, project.tools_file())
    };
    assert!(!file().contains("[tools]"));
    std::fs::write(dir.path().join("mise.toml"), "[env]\nA = \"1\"\n").unwrap();
    assert!(!file().contains("[tools]"));
    std::fs::write(dir.path().join(".mise.toml"), "[tools]\njq = \"1.7\"\n").unwrap();
    assert!(file().contains("[tools] in .mise.toml"), "{}", file());
}
