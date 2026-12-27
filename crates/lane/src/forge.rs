use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::de::IgnoredAny;

use crate::git::{Git, ToolError};
use crate::pull_request::Gh;
use crate::sign_in::{GITHUB_HOST, RemoteHost, remote_host};

const REPOSITORY_ENV: &str = "GH_REPO";
const HOST_ENV: &str = "GH_HOST";
const HOSTS_FILE: &str = "hosts.yml";
const HOSTS_OF_GITHUBS_OWN: [&str; 2] = [".github.com", ".ghe.com"];
const LOOKS_NO_NAME_UP: [&str; 2] = ["-o", "CanonicalizeHostname=no"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forge {
    ServedByGh,
    Another,
    NoHostNamed,
}

impl Gh {
    pub fn forge_of(&self, checkout: &Path) -> Result<Forge, ToolError> {
        let env = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        if self.project.is_none() && env(REPOSITORY_ENV).is_some() {
            return Ok(Forge::ServedByGh);
        }
        let listed = Git::limited_to(self.limit).run(checkout, &["remote", "-v"])?;
        let known = HostsKnownToGh::read(env);
        Ok(forge_among(
            &addresses(&listed, self.project.as_deref()),
            &known,
            |alias| self.ssh_host(checkout, alias, &LOOKS_NO_NAME_UP),
        ))
    }
}

fn addresses<'l>(listed: &'l str, only: Option<&str>) -> BTreeSet<&'l str> {
    listed
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(remote, _)| only.is_none_or(|only| only == *remote))
        .filter_map(|(_, address)| address.split_whitespace().next())
        .collect()
}

fn forge_among(
    addresses: &BTreeSet<&str>,
    known: &HostsKnownToGh,
    behind_alias: impl Fn(&str) -> Option<String>,
) -> Forge {
    let mut hosts = addresses
        .iter()
        .filter_map(|address| remote_host(address))
        .peekable();
    if hosts.peek().is_none() {
        return Forge::NoHostNamed;
    }
    let is_served = hosts.any(|host| match host {
        RemoteHost::Named(host) => known.has(host),
        RemoteHost::OverSsh(host) => {
            known.has(host) || behind_alias(host).is_some_and(|host| known.has(&host))
        }
    });
    match is_served {
        true => Forge::ServedByGh,
        false => Forge::Another,
    }
}

#[derive(Debug, Default)]
struct HostsKnownToGh(BTreeSet<String>);

impl HostsKnownToGh {
    fn read(env: impl Fn(&str) -> Option<String>) -> HostsKnownToGh {
        let signed_in = config_dir(&env)
            .and_then(|dir| std::fs::read_to_string(dir.join(HOSTS_FILE)).ok())
            .and_then(|text| yaml_serde::from_str::<BTreeMap<String, IgnoredAny>>(&text).ok())
            .unwrap_or_default();
        let hosts = signed_in.into_keys().chain(env(HOST_ENV));
        HostsKnownToGh(hosts.map(|host| host.to_lowercase()).collect())
    }

    fn has(&self, host: &str) -> bool {
        let host = host.to_lowercase();
        host == GITHUB_HOST
            || HOSTS_OF_GITHUBS_OWN.iter().any(|end| host.ends_with(end))
            || self.0.contains(&host)
    }
}

pub(crate) fn hosts_file() -> Option<PathBuf> {
    config_dir(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
        .map(|dir| dir.join(HOSTS_FILE))
}

fn config_dir(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("GH_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| env("XDG_CONFIG_HOME").map(|dir| Path::new(&dir).join("gh")))
        .or_else(|| env("HOME").map(|home| Path::new(&home).join(".config/gh")))
}

#[cfg(test)]
mod tests {
    use super::{Forge, HostsKnownToGh, addresses, forge_among};

    fn behind_no_alias(_: &str) -> Option<String> {
        None
    }

    fn forge(listed: &str) -> Forge {
        let known = HostsKnownToGh::default();
        forge_among(&addresses(listed, None), &known, behind_no_alias)
    }

    #[test]
    fn github_is_known_in_every_spelling_and_another_forge_is_told_from_no_host() {
        for (address, expected) in [
            ("https://github.com/o/r.git", Forge::ServedByGh),
            ("git@GitHub.com:o/r.git", Forge::ServedByGh),
            ("ssh://git@ssh.github.com:443/o/r", Forge::ServedByGh),
            ("https://made-up.ghe.com/o/r", Forge::ServedByGh),
            ("https://forge.example.test/o/r.git", Forge::Another),
            ("git@forge.example.test:o/r.git", Forge::Another),
            ("https://notgithub.com/o/r.git", Forge::Another),
            ("https://github.com.example.test/o/r", Forge::Another),
            ("../origin.git", Forge::NoHostNamed),
            ("file:///srv/r.git", Forge::NoHostNamed),
        ] {
            let listed = format!("origin\t{address} (fetch)\norigin\t{address} (push)");
            assert_eq!(forge(&listed), expected, "{address}");
        }
        assert_eq!(forge(""), Forge::NoHostNamed);
    }

    #[test]
    fn one_remote_on_github_is_enough_unless_the_factory_names_another() {
        let listed = "mirror\thttps://github.com/o/r (fetch)\norigin\thttps://forge.example.test/o/r (fetch) [blob:none]";
        let known = HostsKnownToGh::default();
        for (only, expected) in [
            (None, Forge::ServedByGh),
            (Some("mirror"), Forge::ServedByGh),
            (Some("origin"), Forge::Another),
        ] {
            let addresses = addresses(listed, only);
            assert_eq!(forge_among(&addresses, &known, behind_no_alias), expected);
        }
    }

    #[test]
    fn an_ssh_alias_is_judged_by_the_host_behind_it() {
        let known = HostsKnownToGh::default();
        for (behind, expected) in [
            ("github.com", Forge::ServedByGh),
            ("forge.example.test", Forge::Another),
        ] {
            let addresses = addresses("origin\tgit@work:o/r.git (fetch)", None);
            let forge = forge_among(&addresses, &known, |alias| {
                assert_eq!(alias, "work");
                Some(behind.to_owned())
            });
            assert_eq!(forge, expected, "{behind}");
        }
    }

    #[test]
    fn a_host_gh_is_signed_in_to_or_told_of_is_served_by_gh() {
        let config = tempfile::tempdir().unwrap();
        std::fs::write(
            config.path().join("hosts.yml"),
            "github.com:\n    user: ada\nGit.example.test:\n    users:\n        ada:\n    user: ada\n",
        )
        .unwrap();
        let known = HostsKnownToGh::read(|name| match name {
            "GH_CONFIG_DIR" => Some(config.path().display().to_string()),
            "GH_HOST" => Some(String::from("named.example.test")),
            _ => None,
        });
        for (host, is_known) in [
            ("git.example.test", true),
            ("named.example.test", true),
            ("users", false),
            ("forge.example.test", false),
        ] {
            assert_eq!(known.has(host), is_known, "{host}");
        }
    }
}
