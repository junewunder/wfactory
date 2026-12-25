use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::cli::{HostsAdd, HostsCommand};
use crate::output::{Output, Render};

const HOSTS_FILE: &str = "wf/hosts.toml";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hosts {
    #[serde(default)]
    machines: BTreeMap<String, Machine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Machine {
    ssh: String,
    #[serde(default)]
    factories: BTreeMap<String, Place>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub checkout: String,
    pub program: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Reached<'a> {
    pub ssh: &'a str,
    pub place: &'a Place,
}

pub fn hosts_file() -> PathBuf {
    jobs::config_dir().join(HOSTS_FILE)
}

pub fn is_this_machine(name: &str, this_machine: &str) -> bool {
    let short = this_machine.split('.').next().unwrap_or(this_machine);
    name.eq_ignore_ascii_case(this_machine) || name.eq_ignore_ascii_case(short)
}

impl Hosts {
    pub fn read(path: &Path) -> anyhow::Result<Hosts> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Hosts::default());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        toml::from_str(&text).map_err(|error| {
            anyhow::anyhow!(
                "{}: {}. It holds the machines that hosts add names: fix it, or remove it and add them again",
                path.display(),
                error.message()
            )
        })
    }

    fn write(&self, path: &Path) -> anyhow::Result<()> {
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let cannot = || format!("cannot write {}", path.display());
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir).with_context(cannot)?;
        let mut file = tempfile::NamedTempFile::new_in(dir).with_context(cannot)?;
        file.write_all(toml::to_string(self)?.as_bytes())
            .with_context(cannot)?;
        file.persist(&path).with_context(cannot)?;
        Ok(())
    }

    pub fn reach(
        &self,
        name: &str,
        factory: &str,
        this_machine: &str,
    ) -> anyhow::Result<Reached<'_>> {
        let add = format!("{factory} hosts add {name} --ssh HOST --checkout DIR --program PROGRAM");
        let Some(machine) = self.machines.get(name) else {
            let known: Vec<&str> = self
                .machines
                .iter()
                .filter(|(_, machine)| machine.factories.contains_key(factory))
                .map(|(name, _)| name.as_str())
                .chain([this_machine])
                .collect();
            bail!(
                "no machine is named {name:?}: use one of {}, or name it with `{add}`",
                known.join(", ")
            );
        };
        let place = machine.factories.get(factory).with_context(|| {
            format!("nothing says where {factory} is on {name}: say it with `{add}`")
        })?;
        Ok(Reached {
            ssh: &machine.ssh,
            place,
        })
    }

    pub fn others<'a>(
        &'a self,
        factory: &'a str,
        this_machine: &'a str,
    ) -> impl Iterator<Item = (&'a str, Reached<'a>)> {
        self.machines
            .iter()
            .filter(move |(name, _)| !is_this_machine(name, this_machine))
            .filter_map(move |(name, machine)| {
                let place = machine.factories.get(factory)?;
                let reached = Reached {
                    ssh: &machine.ssh,
                    place,
                };
                Some((name.as_str(), reached))
            })
    }

    fn add(&mut self, factory: &str, added: &HostsAdd) -> Listed {
        let machine = self
            .machines
            .entry(added.name.clone())
            .or_insert_with(|| Machine {
                ssh: added.name.clone(),
                factories: BTreeMap::new(),
            });
        if let Some(ssh) = &added.ssh {
            machine.ssh.clone_from(ssh);
        }
        let place = Place {
            checkout: added.checkout.clone(),
            program: added.program.clone(),
        };
        machine.factories.insert(factory.to_owned(), place);
        Listed::of(&added.name, machine, factory)
    }

    fn remove(&mut self, factory: &str, name: &str) -> anyhow::Result<()> {
        let removed = self
            .machines
            .get_mut(name)
            .and_then(|machine| machine.factories.remove(factory));
        if removed.is_none() {
            bail!(
                "{factory} has no machine named {name:?} to remove: hosts list shows those it has"
            );
        }
        self.machines
            .retain(|kept, machine| kept != name || !machine.factories.is_empty());
        Ok(())
    }
}

#[derive(Debug, Serialize)]
struct Listed {
    name: String,
    ssh: String,
    checkout: Option<String>,
    program: Option<String>,
}

impl Listed {
    fn of(name: &str, machine: &Machine, factory: &str) -> Listed {
        let place = machine.factories.get(factory);
        Listed {
            name: name.to_owned(),
            ssh: machine.ssh.clone(),
            checkout: place.map(|place| place.checkout.clone()),
            program: place.map(|place| place.program.clone()),
        }
    }
}

impl Render for Listed {
    fn human(&self) -> String {
        let place = match (&self.checkout, &self.program) {
            (Some(checkout), Some(program)) => format!("runs {program} in {checkout}"),
            _ => String::from("not said where this factory is there: use hosts add"),
        };
        format!("{}  ssh {}  {place}", self.name, self.ssh)
    }
}

#[derive(Debug, Serialize)]
struct List {
    this_machine: String,
    machines: Vec<Listed>,
}

impl Render for List {
    fn human(&self) -> String {
        std::iter::once(format!("{}  this machine\n", self.this_machine))
            .chain(
                self.machines
                    .iter()
                    .map(|machine| format!("{}\n", machine.human())),
            )
            .collect()
    }
}

#[derive(Debug, Serialize)]
struct Removed {
    removed: String,
}

impl Render for Removed {
    fn human(&self) -> String {
        format!("removed {}", self.removed)
    }
}

pub fn answer(command: &HostsCommand, factory: &str, out: Output) -> anyhow::Result<ExitCode> {
    let path = hosts_file();
    let mut hosts = Hosts::read(&path)?;
    let this_machine = os::machine_name();
    match command {
        HostsCommand::Add(added) => {
            if is_this_machine(&added.name, &this_machine) {
                bail!(
                    "{} is this machine, where --machine {} already runs the command without ssh: give the other machine another name",
                    added.name,
                    added.name
                );
            }
            let listed = hosts.add(factory, added);
            hosts.write(&path)?;
            tracing::info!(name: "hosts.added", machine = added.name, factory, "hosts.added");
            out.show(&listed)?;
        }
        HostsCommand::List => out.show(&List {
            this_machine,
            machines: hosts
                .machines
                .iter()
                .map(|(name, machine)| Listed::of(name, machine, factory))
                .collect(),
        })?,
        HostsCommand::Remove { name } => {
            hosts.remove(factory, name)?;
            hosts.write(&path)?;
            tracing::info!(name: "hosts.removed", machine = name, factory, "hosts.removed");
            out.show(&Removed {
                removed: name.clone(),
            })?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub fn parse_machine(text: &str) -> Result<String, String> {
    let named = text.starts_with(|first: char| first.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if named {
        Ok(text.to_owned())
    } else {
        Err(format!(
            "{text:?} is not a machine's name: use letters, digits, -, _ and ., starting with a letter or a digit"
        ))
    }
}

pub fn parse_ssh_host(text: &str) -> Result<String, String> {
    if text.is_empty()
        || text.starts_with('-')
        || text.contains(|c: char| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "{text:?} is not a host for ssh: give one such as laptop or me@laptop.example"
        ));
    }
    Ok(text.to_owned())
}

pub fn parse_checkout(text: &str) -> Result<String, String> {
    if text.starts_with('/') || text.starts_with("~/") {
        Ok(text.to_owned())
    } else {
        Err(format!(
            "{text:?} is not a checkout on another machine: give its absolute path there, or one from the home folder there such as '~/code/project'"
        ))
    }
}

pub fn parse_program(text: &str) -> Result<String, String> {
    if text.trim().is_empty() || text.starts_with('-') {
        return Err(format!(
            "{text:?} is not a program: give its path there, such as '~/.local/bin/factory'"
        ));
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{Hosts, Reached, is_this_machine, parse_checkout, parse_machine, parse_ssh_host};
    use crate::cli::HostsAdd;

    fn added(name: &str, ssh: Option<&str>, checkout: &str) -> HostsAdd {
        HostsAdd {
            name: name.to_owned(),
            ssh: ssh.map(str::to_owned),
            checkout: checkout.to_owned(),
            program: String::from("prog"),
        }
    }

    #[test]
    fn factories_share_a_machine_and_its_host_and_each_has_its_own_checkout_there() {
        let mut hosts = Hosts::default();
        hosts.add("one", &added("den", Some("me@den.example"), "/one"));
        hosts.add("two", &added("den", None, "/two"));
        hosts.add("one", &added("attic", None, "/one"));
        let config = tempfile::tempdir().unwrap();
        let hosts_file = config.path().join("wf/hosts.toml");
        hosts.write(&hosts_file).unwrap();
        let mut hosts = Hosts::read(&hosts_file).unwrap();
        let at = |hosts: &Hosts, name: &str, factory: &str| {
            hosts
                .reach(name, factory, "here")
                .map(|Reached { ssh, place }| (ssh.to_owned(), place.checkout.clone()))
                .map_err(|refused| refused.to_string())
        };
        let there = |ssh: &str, checkout: &str| Ok((ssh.to_owned(), checkout.to_owned()));
        assert_eq!(at(&hosts, "den", "one"), there("me@den.example", "/one"));
        assert_eq!(at(&hosts, "den", "two"), there("me@den.example", "/two"));
        assert_eq!(at(&hosts, "attic", "one"), there("attic", "/one"));
        hosts.remove("one", "den").unwrap();
        assert!(hosts.remove("one", "den").is_err());
        assert_eq!(at(&hosts, "den", "two"), there("me@den.example", "/two"));
        let elsewhere = at(&hosts, "den", "one").unwrap_err();
        assert!(elsewhere.contains("one hosts add den"), "{elsewhere}");
        hosts.remove("two", "den").unwrap();
        let unknown = at(&hosts, "den", "one").unwrap_err();
        assert!(unknown.contains("use one of attic, here"), "{unknown}");
    }

    #[test]
    fn this_machine_answers_to_its_whole_name_and_to_the_first_part_of_it() {
        for name in ["den.example", "den", "Den"] {
            assert!(is_this_machine(name, "den.example"), "{name}");
        }
        assert!(!is_this_machine("den.other", "den.example"));
        assert!(!is_this_machine("attic", "den"));
    }

    #[test]
    fn a_name_a_host_and_a_checkout_that_could_not_work_are_refused() {
        for name in ["", "-x", "a b", ".."] {
            assert!(parse_machine(name).is_err(), "{name:?}");
        }
        for host in ["", "-oProxyCommand=x", "a b"] {
            assert!(parse_ssh_host(host).is_err(), "{host:?}");
        }
        assert!(parse_checkout("code/project").is_err());
        assert!(parse_checkout("~/code/project").is_ok());
    }
}
