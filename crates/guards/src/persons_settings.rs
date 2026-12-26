mod commands;
mod places;

use std::path::Path;

use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, WhatRan,
};

use self::commands::set_by_a_command;
use self::places::PersonsPlaces;
use crate::switch_off::files_changed_as_named;

const ONLY_CHANGES_WHO_MAY_READ: &str = "chmod";
const ASK_FIRST: &str = "Ask the person for their word first, with the exact change and what it is for, or give it to them to make.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    ShellStart,
    Ssh,
    Git,
    Service,
    Desktop,
    Machine,
}

impl Kind {
    fn in_words(self) -> &'static str {
        match self {
            Kind::ShellStart => "a start file of the person's shell",
            Kind::Ssh => "part of the person's ssh configuration",
            Kind::Git => "git's configuration for every repository of the person",
            Kind::Service => "a service or schedule of the person",
            Kind::Desktop => "a setting of the person's desktop",
            Kind::Machine => "part of the configuration of the whole machine",
        }
    }

    fn instead(self) -> String {
        let stays_here = match self {
            Kind::Git => {
                "Use git config --local, which holds in this repository only, or git -c NAME=VALUE for one command."
            }
            Kind::ShellStart => {
                "To set a variable for your own commands, export it in the same call or in a script in the repository."
            }
            Kind::Ssh => "For a connection of your own, give ssh its settings with -F FILE or -o.",
            Kind::Service | Kind::Desktop | Kind::Machine => return String::from(ASK_FIRST),
        };
        format!("{stays_here} If it must hold outside the repository: {ASK_FIRST}")
    }
}

struct Changed {
    named: String,
    kind: Kind,
}

impl Changed {
    fn at(place: &Path, kind: Kind) -> Changed {
        Changed {
            named: place.display().to_string(),
            kind,
        }
    }
}

pub fn guard() -> Guard {
    Guard {
        name: String::from("persons-settings"),
        stops: Pattern::Where(|asked| first_changed(asked).is_some()),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This changes the person's own settings outside the repository, which act on every project and show in no diff.",
            ),
            instead: String::from(ASK_FIRST),
        },
        examples: examples(),
        looks_again: Some(names_the_setting),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Tells(WhatRan {
            happened: String::from(
                "This may have changed the person's own settings outside the repository, which act on every project and show in no diff.",
            ),
            undo: String::from(
                "Put back what it changed, from the words of the call, and tell the person what it was.",
            ),
            next_time: String::from(ASK_FIRST),
        })),
        at_git: None,
    }
}

fn examples() -> Examples {
    Examples {
        stopped: [
            "echo x >> ~/.zshrc",
            "echo x | tee -a \"$HOME/.bashrc\"",
            "sed -i s/a/b/ ~/.profile",
            "cd ~ && echo x >> .zshrc",
            "ln -sf /tmp/zshrc ~/.zshrc",
            "ln -sf /tmp/.zshrc ~/",
            "ln -s \"$PWD/.zshrc\" ~",
            "cd ~ && ln -s /tmp/.zshrc",
            "ln -s -t ~ /tmp/.zshrc",
            "ln -s --target-directory=$HOME /tmp/.zshrc",
            "ln -s /tmp/fish ~/.config/",
            "cp -r /tmp/fish ~/.config/",
            "mv ~/.config/fish /tmp/",
            "rm -rf ~/.config/systemd",
            "cd $HOME && echo x >> .zshrc",
            "rm ~/.ssh/known_hosts",
            "cat key.pub >> ~/.ssh/authorized_keys",
            "python3 -c \"open('/etc/hosts','a').write('x')\"",
            "python3 -c \"import os; open(os.path.expanduser('~/.zshrc'), 'a').write('x')\"",
            "echo x | sudo tee /etc/sysctl.d/a.conf",
            "cp a.service ~/.config/systemd/user/a.service",
            "git config --global user.name x",
            "git config --global alias.lg '-p log'",
            "git config --global alias.st '-c color.status=always status'",
            "git config --global a.b --list",
            "git config --global --unset user.name",
            "git config set --global user.name x",
            "sudo git config --system a.b c",
            "git config --file ~/.gitconfig a.b c",
            "HOME=$HOME git config --global a.b c",
            "GIT_CONFIG_GLOBAL=~/.gitconfig git config --global a.b c",
            "systemctl --user enable a.timer",
            "systemctl enable --user --now a.timer",
            "echo '* * * * * a' | crontab -",
            "crontab jobs.txt",
            "crontab -r",
            "defaults write com.example.a b -bool true",
            "gsettings set org.example.a b c",
        ]
        .map(Example::runs)
        .into_iter()
        .chain([Example::edits("/etc/hosts")])
        .collect(),
        let_through: [
            "cat ~/.zshrc",
            "cp ~/.zshrc /tmp/zshrc",
            "echo x >> .zshrc",
            "echo x > ~/.cache/a/b",
            "echo x > /tmp/etc/hosts",
            "echo x > ~/.config/fish/functions/a.fish",
            "ln -s ~/.zshrc /tmp/",
            "ln -s /tmp/a ~/",
            "mv -t ~ /tmp/a",
            "find ~ -name '*.pyc' -delete",
            "cd ~ && sed -i '' s/a/b/ notes.md",
            "chmod 600 ~/.ssh/config",
            "HOME=/tmp/h; echo x >> ~/.zshrc",
            "export HOME=$(mktemp -d); echo x >> ~/.zshrc",
            "export HOME=/tmp/h; f=~/.zshrc; echo x >> $f",
            "export HOME=/tmp/h; echo x >> ~/\".zshrc\"",
            "export HOME=/tmp; cd; echo x >> .zshrc",
            "git config user.name x",
            "git config --local user.name x",
            "git config a.b --global x",
            "git config --global --get user.name",
            "git config --global user.name",
            "git config --global --type=bool --get a.b",
            "git config get --global user.name",
            "git config --global --list",
            "git config --file /tmp/a.cfg a.b c",
            "HOME=/tmp/h git config --global a.b c",
            "HOME=$(mktemp -d) git config --global a.b c",
            "GIT_CONFIG_GLOBAL=/tmp/a.cfg git config --global a.b c",
            "git commit -m 'Say what git config --global a.b c does'",
            "ssh host 'echo x >> ~/.zshrc'",
            "systemctl --user status a.timer",
            "systemctl --user restart a.service",
            "systemctl --user is-enabled a.timer",
            "crontab -l",
            "defaults read com.example.a",
            "defaults write /tmp/Info.plist a b",
            "gsettings get org.example.a b",
        ]
        .map(Example::runs)
        .into_iter()
        .chain([Example::edits(".zshrc"), Example::edits("etc/hosts")])
        .collect(),
    }
}

fn first_changed(asked: &Asked<'_>) -> Option<Changed> {
    let person = PersonsPlaces::seen_from(&asked.event().folder);
    let by_a_command = || {
        asked
            .ran_in_folders()
            .iter()
            .find_map(|found| set_by_a_command(found, &person))
    };
    files_changed_as_named(asked, &[ONLY_CHANGES_WHO_MAY_READ])
        .iter()
        .find_map(|changed| {
            if changed.with_all_below_it {
                person.holds_it_or_what_is_below(&changed.path)
            } else {
                person.holds(&changed.path)
            }
        })
        .map(|(place, kind)| Changed::at(&place, kind))
        .or_else(by_a_command)
}

fn names_the_setting(asked: &Asked<'_>, _: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    Ok(first_changed(asked).map(|Changed { named, kind }| Found {
        answer: Answer::Refuse,
        advice: Advice {
            reason: format!(
                "This changes {named}, {}. It acts outside this repository and shows in no diff.",
                kind.in_words()
            ),
            instead: kind.instead(),
        },
    }))
}

#[cfg(test)]
mod tests;
