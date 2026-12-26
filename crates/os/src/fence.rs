use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::promised::PROMISE_ENV;
use crate::{JobSpec, Sandbox, System};

pub const SHARED_MEMORY: &str = "/dev/shm";

const TEMPORARY_ON_A_MAC: [&str; 3] = ["/private/tmp", "/private/var/tmp", "/private/var/folders"];

pub const NO_OWN_NETWORK_EXIT: i32 = 225;

pub const OWN_NETWORK_GUARD: &str = "own=$(readlink /proc/self/ns/net) && [ -n \"$own\" ] && [ \"$own\" != \"$0\" ] || { echo 'wf: systemd started this fenced job in the network namespace wf runs in, so PrivateNetwork was skipped and the job did not run' >&2; exit 225; }; [ -r /proc/net/dev ] || { echo 'wf: this fenced job cannot list its network interfaces, so it cannot be shown to have none, and the job did not run' >&2; exit 225; }; while read -r name rest; do case \"$name\" in Inter-*|face|lo:) ;; *) echo \"wf: this fenced job can reach the network interface ${name%:}, so PrivateNetwork was skipped and the job did not run\" >&2; exit 225 ;; esac; done < /proc/net/dev; exec \"$@\"";

pub const NETWORK_NAMESPACE: &str = "/proc/self/ns/net";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    pub network: String,
    pub hidden: Vec<PathBuf>,
}

impl Host {
    pub fn here() -> Result<Host, String> {
        let network = std::fs::read_link(NETWORK_NAMESPACE)
            .map_err(|error| {
                format!("cannot read {NETWORK_NAMESPACE}, so a fenced job's own network cannot be told from wf's: {error}")
            })?
            .to_string_lossy()
            .into_owned();
        Ok(Host {
            network,
            hidden: hidden_by_every_fence(),
        })
    }

    pub fn unfenced() -> Host {
        Host {
            network: String::new(),
            hidden: Vec::new(),
        }
    }
}

pub fn hidden_by_every_fence() -> Vec<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
        && dir.is_absolute()
    {
        candidates.push(dir);
    }
    if let Ok(own) = std::fs::metadata("/proc/self") {
        candidates.push(PathBuf::from(format!("/run/user/{}", own.uid())));
    }
    candidates.push(PathBuf::from(SHARED_MEMORY));
    if System::HERE == System::MacOs {
        candidates.extend(TEMPORARY_ON_A_MAC.map(PathBuf::from));
    }
    let mut hidden: Vec<PathBuf> = Vec::new();
    for path in candidates {
        for form in [Some(path.clone()), std::fs::canonicalize(&path).ok()]
            .into_iter()
            .flatten()
        {
            if form.is_dir() && !hidden.contains(&form) {
                hidden.push(form);
            }
        }
    }
    hidden
}

fn takes(path: &Path) -> bool {
    path.is_absolute()
        && path.to_str().is_some_and(|shown| {
            !shown
                .chars()
                .any(|c| c == '"' || c == '\\' || c == ':' || c.is_control())
        })
}

fn sandbox_path_refusal(sandbox: &Sandbox) -> Option<String> {
    sandbox
        .hidden
        .iter()
        .chain(&sandbox.writable)
        .chain(&sandbox.read_only)
        .find(|path| !takes(path))
        .map(|path| {
            format!(
                "{} is not a path systemd takes in a sandbox property: it must be absolute UTF-8, with no quote, backslash, colon or control character",
                path.display()
            )
        })
}

pub fn fence_refusal(spec: &JobSpec) -> Option<String> {
    let sandbox = spec.sandbox.as_ref()?;
    if let Some(why) = sandbox_path_refusal(sandbox) {
        return Some(why);
    }
    refused_by_env(spec)
}

pub(crate) fn refused_by_env(spec: &JobSpec) -> Option<String> {
    if let Some(name) = PROMISE_ENV
        .iter()
        .copied()
        .find(|name| spec.env.contains_key(*name))
    {
        return Some(format!(
            "the environment passed to a fenced job names {name}, which wf sets on the unit for its own promise and never gives a fenced command; pass it under another name"
        ));
    }
    if let Some(name) = spec
        .env
        .keys()
        .find(|name| name.is_empty() || name.contains('='))
    {
        return Some(format!(
            "the environment passed to a fenced job names {name:?}, which env -i cannot set: a name is not empty and holds no ="
        ));
    }
    let given = spec.command.first()?;
    let launched = spec.command_in_dir().into_iter().next()?;
    match (
        given.contains('='),
        launched.as_encoded_bytes().contains(&b'='),
    ) {
        (true, _) => Some(format!(
            "a fenced job's program {given} holds a =, so env -i would take it for a variable; name the program by a path without one"
        )),
        (false, true) => Some(format!(
            "a fenced job's program {given} is found in its directory {}, which holds a =, so env -i would take {} for a variable; run the job from a directory without one or name the program by an absolute path",
            spec.dir.display(),
            launched.display()
        )),
        (false, false) => None,
    }
}

pub fn fenced_command(spec: &JobSpec, host: &Host) -> Vec<OsString> {
    ["sh", "-c", OWN_NETWORK_GUARD, host.network.as_str()]
        .into_iter()
        .map(OsString::from)
        .chain(given_only("env", &spec.env, spec))
        .collect()
}

pub(crate) fn given_only(
    program: &str,
    env: &BTreeMap<String, String>,
    spec: &JobSpec,
) -> Vec<OsString> {
    let mut command: Vec<OsString> = [program, "-i", "--"].map(OsString::from).to_vec();
    command.extend(
        env.iter()
            .map(|(name, value)| OsString::from(format!("{name}={value}"))),
    );
    command.extend(spec.command_in_dir());
    command
}
