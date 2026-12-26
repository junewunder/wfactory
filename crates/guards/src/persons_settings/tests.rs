use std::os::unix::fs::symlink;
use std::path::PathBuf;

use wf::report::shell::everything_ran_from;

use super::*;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in [
            "home/.ssh",
            "repo/.git/refs",
            "dotfiles/.git/refs",
            "dotfiles/ssh",
        ] {
            std::fs::create_dir_all(world.at(folder)).unwrap();
        }
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn places(&self, session_in: &str) -> PersonsPlaces {
        PersonsPlaces::named_by(&self.at(session_in), |name| match name {
            "HOME" => Some(self.at("home")),
            "XDG_CONFIG_HOME" => Some(self.at("config")),
            "ZDOTDIR" => Some(self.at("zsh")),
            _ => None,
        })
    }

    fn held(&self, session_in: &str, file: &str) -> Option<(PathBuf, Kind)> {
        self.places(session_in).holds(&self.at(file))
    }
}

#[test]
fn a_place_is_held_in_any_case_where_case_does_not_matter() {
    let world = World::new();
    let git_entry = world.at("home/.git");
    std::fs::write(&git_entry, "gitdir: ../store").unwrap();
    if !world.at("home/.GIT").exists() {
        assert_eq!(world.held("repo", "home/.ZSHRC"), None);
        std::fs::hard_link(&git_entry, world.at("home/.GIT")).unwrap();
    }
    for file in [
        "home/.ZSHRC",
        "home/.SSH/config",
        "home/.Config/Fish/config.fish",
    ] {
        assert!(world.held("repo", file).is_some(), "{file}");
    }
    assert_eq!(world.held("repo", "home/.zshrc.BAK"), None);
}

#[test]
fn the_places_of_the_person_are_held_and_everything_else_passes() {
    let world = World::new();
    for (file, kind) in [
        ("home/.zshrc", Some(Kind::ShellStart)),
        ("zsh/.zshrc", Some(Kind::ShellStart)),
        ("home/.config/fish/config.fish", Some(Kind::ShellStart)),
        ("home/.ssh/config", Some(Kind::Ssh)),
        ("home/.ssh", Some(Kind::Ssh)),
        ("home/.gitconfig", Some(Kind::Git)),
        ("home/.config/git/ignore", Some(Kind::Git)),
        ("config/git/config", Some(Kind::Git)),
        ("config/systemd/user/a.timer", Some(Kind::Service)),
        ("home/Library/LaunchAgents/a.plist", Some(Kind::Service)),
        ("repo/../home/./.zshrc", Some(Kind::ShellStart)),
        ("home/.zshrc.bak", None),
        ("home/.cache/a", None),
        ("home/.config/other/config", None),
        ("home/.claude/settings.json", None),
        ("home/.local/share/applications/a.desktop", None),
        ("home/other/.zshrc", None),
        ("repo/.zshrc", None),
        ("dotfiles/.zshrc", None),
        ("repo/etc/hosts", None),
        ("home", None),
    ] {
        let held = world.held("repo", file).map(|(_, kind)| kind);
        assert_eq!(held, kind, "{file}");
    }
    let hosts = world.places("repo").holds(Path::new("/etc/hosts"));
    assert_eq!(hosts.map(|(_, kind)| kind), Some(Kind::Machine));
}

#[test]
fn a_folder_changed_as_a_whole_takes_the_places_below_it_along() {
    let world = World::new();
    symlink(world.at("home"), world.at("repo/house")).unwrap();
    symlink(world.at("home/.config"), world.at("repo/linked")).unwrap();
    for (folder, kind) in [
        ("home/.config/fish", Some(Kind::ShellStart)),
        ("home/.config/nushell/", Some(Kind::ShellStart)),
        ("home/.config/systemd", Some(Kind::Service)),
        ("config/systemd", Some(Kind::Service)),
        ("home/.config", Some(Kind::ShellStart)),
        ("home", Some(Kind::ShellStart)),
        ("zsh", Some(Kind::ShellStart)),
        ("repo/house/.config/fish", Some(Kind::ShellStart)),
        ("home/.ssh", Some(Kind::Ssh)),
        ("home/.config/fish/functions", None),
        ("home/.config/fish/functions/a.fish", None),
        ("home/.config/other", None),
        ("repo/house", None),
        ("repo/linked", None),
        ("repo", None),
    ] {
        let person = world.places("repo");
        let held = person.holds_it_or_what_is_below(&world.at(folder));
        assert_eq!(held.map(|(_, kind)| kind), kind, "{folder}");
    }
    std::fs::create_dir_all(world.at("home/.git/refs")).unwrap();
    let own = world.places("home");
    let held = own.holds_it_or_what_is_below(&world.at("home/.config/fish"));
    assert_eq!(held, None);
}

#[test]
fn a_path_through_a_link_counts_as_what_it_points_to() {
    let world = World::new();
    symlink("../home/.zshrc", world.at("repo/linked")).unwrap();
    symlink(world.at("home"), world.at("repo/house")).unwrap();
    symlink(world.at("home"), world.at("other-name-of-home")).unwrap();
    for file in [
        "repo/linked",
        "repo/house/.zshrc",
        "other-name-of-home/.zshrc",
    ] {
        let held = world.held("repo", file);
        assert_eq!(
            held,
            Some((world.at("home/.zshrc"), Kind::ShellStart)),
            "{file}"
        );
    }
    symlink("loop", world.at("repo/loop")).unwrap();
    assert_eq!(world.held("repo", "repo/loop"), None);
}

#[test]
fn a_checkout_of_dotfiles_is_edited_there_and_not_through_the_home_folder() {
    let world = World::new();
    std::fs::write(world.at("dotfiles/.zshrc"), "").unwrap();
    symlink("../dotfiles/.zshrc", world.at("home/.zshrc")).unwrap();
    std::fs::remove_dir(world.at("home/.ssh")).unwrap();
    symlink("../dotfiles/ssh", world.at("home/.ssh")).unwrap();
    for session_in in ["repo", "dotfiles"] {
        assert_eq!(world.held(session_in, "dotfiles/.zshrc"), None);
        assert_eq!(world.held(session_in, "dotfiles/ssh/config"), None);
        assert!(world.held(session_in, "home/.zshrc").is_some());
    }
    assert!(world.held("repo", "home/.ssh/config").is_some());
    assert_eq!(world.held("dotfiles", "home/.ssh/config"), None);
}

#[test]
fn a_home_folder_that_is_a_checkout_is_edited_by_a_session_in_it() {
    let world = World::new();
    std::fs::create_dir_all(world.at("home/.git/refs")).unwrap();
    assert_eq!(world.held("home", "home/.zshrc"), None);
    assert!(world.held("repo", "home/.zshrc").is_some());
}

#[test]
fn a_command_is_held_when_it_changes_a_setting_and_not_when_it_reads_one() {
    let world = World::new();
    let person = world.places("repo");
    let gitconfig = world.at("home/.gitconfig");
    let gitconfig = gitconfig.display();
    let is_held = |command: &str| {
        everything_ran_from(command, &world.at("repo"))
            .iter()
            .any(|found| set_by_a_command(found, &person).is_some())
    };
    for command in [
        "git config --global a.b c",
        "git config --global a.b ''",
        "git -C sub config --global --add a.b c",
        "git config --global --type bool a.b true",
        "git config --global -e",
        "git config edit --global",
        "git config --system a.b c",
        "git config --global alias.lg '-p log'",
        "git config --global alias.st '-c color.status=always status'",
        "git config --global a.b --list",
        "git config --global a.b --help",
        "git config set --global a.b -x",
        "git config --global set a.b --get",
        "git config unset --global a.b",
        &format!("git config -f {gitconfig} a.b c"),
        &format!(
            "HOME={} git config --global a.b c",
            world.at("home").display()
        ),
        "systemctl --user --now enable a",
        "systemctl mask a",
        "crontab -u a jobs",
        "crontab -e",
        "defaults -currentHost write a b c",
        "defaults write ~/Library/Preferences/a b c",
        "gsettings --schemadir a set b c d",
        "gsettings reset a b",
    ] {
        assert!(is_held(command), "{command}");
    }
    for command in [
        "git config --global --type bool a.b",
        "git config --global --get-all a.b",
        "git config --global --get a.b c",
        "git config --global --show-origin --list",
        "git config --global get --default x a.b",
        "git config --global --help",
        "git config --file=a.cfg a.b c",
        "git config a.b --global-looking",
        "git config a.b --global x",
        "git config set a.b --global",
        "git config get --global --all a.b",
        "git config list --global",
        "export HOME=/tmp/h; git config --global a.b c",
        "HOME=/tmp/h sh -c 'git config --global a.b c'",
        "GIT_CONFIG_SYSTEM=/tmp/a git config --system a.b c",
        "systemctl --user daemon-reload",
        "systemctl --user --root=/tmp/a enable a",
        "systemctl -H host enable a",
        "crontab -l -u a",
        "gsettings list-schemas",
        "defaults write \"$PWD/Info\" a b",
    ] {
        assert!(!is_held(command), "{command}");
    }
}
