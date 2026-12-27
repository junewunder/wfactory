use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, bail};
use serde::Serialize;

use super::json_in_place::Unfit;
use super::mcp_entry::{pinned_entry, starts_the_pinned_server};
use super::{MCP_JSON, MCP_SERVER, Planned, Written, plain};
use crate::cli::WriteLauncherAsked;
use crate::mcp::{METHOD_NOT_FOUND, PROTOCOL_VERSIONS};
use crate::output::Render;

pub(crate) const PINNED_LAUNCHER: &str = "wf.sh";
pub(super) const PINNED_LAUNCHER_MARK: &str =
    "# wf's launcher for this repository, written by wf write-launcher";
const RELEASES: &str = "https://github.com/junewunder/wfactory/releases/download";
const SYSTEMS: [&str; 4] = [
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-musl",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-musl",
];
const CACHE_FOLDER: &str = "wf";
const PROGRAM: &str = "wf";
const CHECKSUM_DIGITS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pinned {
    version: String,
    releases: String,
    checksums: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PinnedHere {
    pub(crate) version: String,
    pub(crate) packed_as: Option<String>,
}

fn this_system() -> Option<&'static str> {
    let of_linux = std::env::consts::OS == "linux";
    let of_a_mac = std::env::consts::OS == "macos";
    SYSTEMS.into_iter().find(|system| {
        system.starts_with(std::env::consts::ARCH)
            && (of_linux && system.contains("-linux-") || of_a_mac && system.contains("-apple-"))
    })
}

fn is_a_checksum(text: &str) -> bool {
    text.len() == CHECKSUM_DIGITS && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn is_a_version(text: &str) -> bool {
    plain(text) && !text.contains('/')
}

impl PinnedHere {
    pub(crate) fn of_the_launcher_in(top: &Path) -> anyhow::Result<Option<PinnedHere>> {
        let path = top.join(PINNED_LAUNCHER);
        let text = match std::fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        if text.lines().nth(1) != Some(PINNED_LAUNCHER_MARK) {
            return Ok(None);
        }
        PinnedHere::read(&text).map(Some).with_context(|| {
            format!(
                "{} does not name one version of wf, so which one this repository needs cannot be told: put back the file wf write-launcher wrote, or run that again",
                path.display()
            )
        })
    }

    pub(super) fn read(launcher: &str) -> Option<PinnedHere> {
        let mut versions = launcher
            .lines()
            .filter_map(|line| line.strip_prefix("version="));
        let version = versions.next().filter(|version| is_a_version(version))?;
        if versions.next().is_some() {
            return None;
        }
        let packed_as = this_system().and_then(|system| {
            let checksum = launcher.lines().find_map(|line| {
                line.trim()
                    .strip_prefix(system)?
                    .strip_prefix(") echo ")?
                    .strip_suffix(" ;;")
            })?;
            is_a_checksum(checksum).then(|| format!("wf-{version}-{system}-{checksum}"))
        });
        Some(PinnedHere {
            version: version.to_owned(),
            packed_as,
        })
    }
}

pub(crate) fn is_launcher_cache(name: &str) -> bool {
    let Some((archive, checksum)) = name.rsplit_once('-') else {
        return false;
    };
    is_a_checksum(checksum) && version_and_system(&format!("{archive}.tar.gz")).is_some()
}

pub(crate) fn cache() -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_CACHE_HOME")
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))
        .map(|cache| cache.join(CACHE_FOLDER))
}

pub(crate) fn cached_program(packed_as: &str) -> Option<PathBuf> {
    let is_one_folder_of_wfs = packed_as.starts_with("wf-") && is_a_version(packed_as);
    if !is_one_folder_of_wfs {
        return None;
    }
    let program = cache()?.join(packed_as).join(PROGRAM);
    program.is_file().then_some(program)
}

pub(crate) fn this_program_is_packed_as() -> Option<String> {
    let exe = os::executable().ok()?.canonicalize().ok()?;
    let packed_as = exe.parent()?.file_name()?.to_str()?;
    let cached = cached_program(packed_as)?.canonicalize().ok()?;
    (cached == exe).then(|| packed_as.to_owned())
}

fn version_and_system(archive: &str) -> Option<(&str, &'static str)> {
    let packed = archive.strip_prefix("wf-")?.strip_suffix(".tar.gz")?;
    SYSTEMS.into_iter().find_map(|system| {
        let version = packed.strip_suffix(system)?.strip_suffix('-')?;
        is_a_version(version).then_some((version, system))
    })
}

impl Pinned {
    pub(crate) fn from_checksums(listed: &str) -> anyhow::Result<Pinned> {
        let mut pinned: Option<Pinned> = None;
        for line in listed.lines() {
            let Some((checksum, archive)) = line.split_once(char::is_whitespace) else {
                continue;
            };
            let archive = archive.trim_start().trim_start_matches('*').trim_end();
            let Some((version, system)) = version_and_system(archive) else {
                continue;
            };
            if !is_a_checksum(checksum) {
                bail!(
                    "{checksum:?} is no SHA-256 checksum of {archive}: take the SHA256SUMS of a release as it is"
                );
            }
            let pinned = pinned.get_or_insert_with(|| Pinned {
                version: version.to_owned(),
                releases: RELEASES.to_owned(),
                checksums: BTreeMap::new(),
            });
            if pinned.version != version {
                bail!(
                    "it lists archives of wf {} and of wf {version}, and a repository pins one: take the SHA256SUMS of one release",
                    pinned.version
                );
            }
            if pinned
                .checksums
                .insert(system.to_owned(), checksum.to_ascii_lowercase())
                .is_some()
            {
                bail!("it lists {archive} twice: take the SHA256SUMS of a release as it is");
            }
        }
        pinned.with_context(|| {
            format!(
                "it lists no archive of wf, such as wf-VERSION-{}.tar.gz: take the SHA256SUMS of a release",
                SYSTEMS[SYSTEMS.len() - 1]
            )
        })
    }

    pub(crate) fn from_launcher(script: &str) -> anyhow::Result<Pinned> {
        if script.lines().nth(1) != Some(PINNED_LAUNCHER_MARK) {
            bail!("wf did not write it: its second line is not {PINNED_LAUNCHER_MARK:?}");
        }
        let after = |start: &str| script.lines().find_map(|line| line.strip_prefix(start));
        let version = after("version=")
            .filter(|version| plain(version) && !version.contains('/'))
            .context("it has no line version=VERSION")?;
        let releases = after("releases='")
            .and_then(|rest| rest.strip_suffix('\''))
            .filter(|releases| !releases.contains('\''))
            .context("it has no line releases='URL'")?;
        let checksums: BTreeMap<String, String> = script
            .lines()
            .filter_map(|line| {
                let (system, rest) = line.trim_start().split_once(") echo ")?;
                let checksum = rest.strip_suffix(" ;;")?;
                (plain(system) && is_a_checksum(checksum))
                    .then(|| (system.to_owned(), checksum.to_owned()))
            })
            .collect();
        if checksums.is_empty() {
            bail!("it holds no checksum");
        }
        Ok(Pinned {
            version: version.to_owned(),
            releases: releases.to_owned(),
            checksums,
        })
    }

    pub(crate) fn released_at(self, releases: &str) -> Pinned {
        Pinned {
            releases: releases.to_owned(),
            ..self
        }
    }

    pub(crate) fn version(&self) -> &str {
        &self.version
    }

    pub(crate) fn releases(&self) -> &str {
        &self.releases
    }

    pub(crate) fn systems(&self) -> Vec<String> {
        self.checksums.keys().cloned().collect()
    }

    pub(crate) fn launcher(&self) -> String {
        let checksums = self
            .checksums
            .iter()
            .map(|(system, checksum)| format!("  {system}) echo {checksum} ;;"))
            .collect::<Vec<_>>()
            .join("\n");
        [
            ("@STAND_IN@", include_str!("stand_in.sh")),
            ("@MARK@", PINNED_LAUNCHER_MARK),
            ("@PINNED@", &self.version),
            ("@RELEASES@", &self.releases),
            ("@SYSTEMS@", &self.systems().join(", ")),
            ("@CHECKSUMS@", &checksums),
            ("@NAME@", "wf"),
            ("@VERSION@", PROTOCOL_VERSIONS[0]),
            ("@METHOD_NOT_FOUND@", &METHOD_NOT_FOUND.to_string()),
        ]
        .into_iter()
        .fold(
            String::from(include_str!("pinned.sh")),
            |script, (blank, filled)| script.replace(blank, filled),
        )
    }

    pub(super) fn write_at(&self, top: &Path) -> anyhow::Result<LauncherWritten> {
        let path = top.join(PINNED_LAUNCHER);
        let text = self.launcher();
        let done = match std::fs::read(&path) {
            Ok(bytes) if bytes == text.as_bytes() => Written::Unchanged,
            Ok(bytes) => {
                if String::from_utf8_lossy(&bytes).lines().nth(1) != Some(PINNED_LAUNCHER_MARK) {
                    bail!(
                        "{} is there and wf did not write it (its second line is not {PINNED_LAUNCHER_MARK:?}), so it stays: move it away, then run write-launcher again",
                        path.display()
                    );
                }
                Written::Updated
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Written::Added,
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        let planned = Planned {
            path,
            done,
            text,
            executable: true,
        };
        planned.write()?;
        Ok(LauncherWritten {
            path: planned.path,
            done,
            version: self.version.clone(),
            systems: self.systems(),
        })
    }
}

pub(crate) fn write_pinned_launcher(asked: &WriteLauncherAsked) -> anyhow::Result<LauncherWritten> {
    let listed = std::fs::read_to_string(&asked.checksums)
        .with_context(|| format!("cannot read {}", asked.checksums.display()))?;
    let top = crate::logging::git_toplevel().context(
        "write-launcher writes wf.sh at the top of the checkout it runs in, and this directory is not in one",
    )?;
    Pinned::from_checksums(&listed)
        .with_context(|| format!("{} pins nothing", asked.checksums.display()))?
        .write_at(&top)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PinnedServer {
    Stands,
    NoEntry,
    AnotherEntry,
    NoLauncher,
    NotJson,
    Unread(String),
}

impl PinnedServer {
    pub(crate) fn in_checkout(top: &Path) -> PinnedServer {
        let text = match std::fs::read_to_string(top.join(MCP_JSON)) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return PinnedServer::NoEntry;
            }
            Err(error) => return PinnedServer::Unread(error.to_string()),
        };
        match starts_the_pinned_server(&text) {
            Err(Unfit::NotJson(_)) => PinnedServer::NotJson,
            Err(unfit) => PinnedServer::Unread(unfit.to_string()),
            Ok(None) => PinnedServer::NoEntry,
            Ok(Some(false)) => PinnedServer::AnotherEntry,
            Ok(Some(true)) => match std::fs::read(top.join(PINNED_LAUNCHER)) {
                Ok(bytes)
                    if String::from_utf8_lossy(&bytes).lines().nth(1)
                        == Some(PINNED_LAUNCHER_MARK) =>
                {
                    PinnedServer::Stands
                }
                _ => PinnedServer::NoLauncher,
            },
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct LauncherWritten {
    path: PathBuf,
    pub(super) done: Written,
    version: String,
    systems: Vec<String>,
}

pub(crate) fn fetches_with(top: &Path) -> String {
    let launcher = top.join(PINNED_LAUNCHER).to_string_lossy().into_owned();
    lane::shell_join(&[String::from("sh"), launcher, String::from("get")])
}

pub(crate) fn answer_in_the_servers_place(text: &str) -> anyhow::Result<ExitCode> {
    let answer = [
        ("@NAME@", "wf"),
        ("@VERSION@", PROTOCOL_VERSIONS[0]),
        ("@METHOD_NOT_FOUND@", &METHOD_NOT_FOUND.to_string()),
    ]
    .into_iter()
    .fold(
        String::from(include_str!("stand_in.sh")),
        |script, (blank, filled)| script.replace(blank, filled),
    );
    let script = format!(
        "{answer}\ntext=$1\ntool=\nversions=\nwhile IFS= read -r line || [ -n \"$line\" ]; do\n  answer \"$line\"\ndone\n"
    );
    let ran = Command::new("sh")
        .args(["-c", &script, "wf", text])
        .status()
        .context("cannot start sh")?;
    Ok(if ran.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

impl Render for LauncherWritten {
    fn human(&self) -> String {
        let path = self.path.display();
        let pins = format!("wf {} for {}", self.version, self.systems.join(", "));
        let written = match self.done {
            Written::Unchanged => format!("{path} already pins {pins}: nothing changed\n"),
            Written::Added | Written::Updated => format!(
                "wrote {path}, which pins {pins}: commit it, and `sh {PINNED_LAUNCHER} COMMAND` runs that wf on those systems\n"
            ),
        };
        let server = serde_json::json!({"mcpServers": {(MCP_SERVER): pinned_entry()}});
        format!(
            "{written}For sessions that start anywhere in the checkout, including submodules, add this server to {MCP_JSON}\n{server}\n"
        )
    }
}
