use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::{Display, Formatter};
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use crate::machine_folder::System;
use crate::run::run;
use crate::{Processes, Ps};

const PROC: &str = "/proc";
const TCP_TABLES: [&str; 2] = ["/proc/self/net/tcp", "/proc/self/net/tcp6"];
const LISTENS: &str = "0A";
const LOCAL_ADDRESS: usize = 1;
const STATE: usize = 3;
const INODE: usize = 9;
const LSOF: &str = "/usr/sbin/lsof";
const LSOF_TELLS_WHO_LISTENS: [&str; 6] = ["-n", "-P", "-w", "-iTCP", "-sTCP:LISTEN", "-Fpn"];
const LSOF_ANSWERS_WITHIN: Duration = Duration::from_secs(5);
const COMMAND_SHOWN_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortHolder {
    Process { pid: u32, command: String },
    OutOfSight,
}

impl Display for PortHolder {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            PortHolder::Process { pid, command } if command.is_empty() => {
                write!(f, "process {pid}")
            }
            PortHolder::Process { pid, command } => {
                let shown: String = command.chars().take(COMMAND_SHOWN_CHARS).collect();
                let cut = if shown.len() < command.len() {
                    "…"
                } else {
                    ""
                };
                write!(f, "process {pid} (`{shown}{cut}`)")
            }
            PortHolder::OutOfSight => f.write_str("a process that this account cannot look into"),
        }
    }
}

pub(crate) fn who_listens(ports: &BTreeSet<u16>) -> Result<BTreeMap<u16, PortHolder>, String> {
    let mut pids = match System::HERE {
        System::Linux => told_by_proc(ports)?,
        System::MacOs => told_by_lsof(Path::new(LSOF))?,
    };
    pids.retain(|port, _| ports.contains(port));
    let commands: BTreeMap<u32, String> = if pids.values().any(Option::is_some) {
        let listed = Ps::default().list().map_err(|error| error.to_string())?;
        listed
            .into_iter()
            .map(|listed| (listed.process.pid, listed.command))
            .collect()
    } else {
        BTreeMap::new()
    };
    Ok(pids
        .into_iter()
        .map(|(port, pid)| {
            let holder = pid.map_or(PortHolder::OutOfSight, |pid| PortHolder::Process {
                pid,
                command: commands.get(&pid).cloned().unwrap_or_default(),
            });
            (port, holder)
        })
        .collect())
}

fn told_by_proc(ports: &BTreeSet<u16>) -> Result<BTreeMap<u16, Option<u32>>, String> {
    let mut sockets = Vec::new();
    for table in TCP_TABLES {
        match std::fs::read_to_string(table) {
            Ok(told) => sockets.extend(parse_tcp_table(&told)),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{table} cannot be read: {error}")),
        }
    }
    sockets.retain(|(port, _)| ports.contains(port));
    if sockets.is_empty() {
        return Ok(BTreeMap::new());
    }
    let holders = holders_of(
        &sockets
            .iter()
            .map(|(_, inode)| socket_link(inode))
            .collect(),
    )
    .map_err(|error| format!("{PROC} cannot be read: {error}"))?;
    let mut pids = BTreeMap::new();
    for (port, inode) in sockets {
        let pid = holders.get(&socket_link(&inode)).copied();
        let known = pids.entry(port).or_insert(pid);
        *known = known.or(pid);
    }
    Ok(pids)
}

fn socket_link(inode: &str) -> String {
    format!("socket:[{inode}]")
}

fn parse_tcp_table(told: &str) -> Vec<(u16, String)> {
    told.lines()
        .filter_map(|line| {
            let columns: Vec<&str> = line.split_whitespace().collect();
            if *columns.get(STATE)? != LISTENS {
                return None;
            }
            let (_, port) = columns.get(LOCAL_ADDRESS)?.rsplit_once(':')?;
            let port = u16::from_str_radix(port, 16).ok()?;
            Some((port, (*columns.get(INODE)?).to_owned()))
        })
        .collect()
}

fn holders_of(sockets: &BTreeSet<String>) -> std::io::Result<BTreeMap<String, u32>> {
    let mut pids: Vec<u32> = std::fs::read_dir(PROC)?
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect();
    pids.sort_unstable();
    let mut holders = BTreeMap::new();
    for pid in pids {
        let Ok(fds) = std::fs::read_dir(format!("{PROC}/{pid}/fd")) else {
            continue;
        };
        for link in fds.flatten().filter_map(|fd| fd.path().read_link().ok()) {
            if let Some(socket) = link.to_str().and_then(|link| sockets.get(link)) {
                holders.entry(socket.clone()).or_insert(pid);
            }
        }
    }
    Ok(holders)
}

fn told_by_lsof(lsof: &Path) -> Result<BTreeMap<u16, Option<u32>>, String> {
    let args = LSOF_TELLS_WHO_LISTENS.map(OsString::from);
    let ran = run(lsof, &args, LSOF_ANSWERS_WITHIN).map_err(crate::RunError::why)?;
    let found_none = ran.stdout.is_empty() && ran.stderr.trim().is_empty();
    if !ran.succeeded() && ran.stdout.is_empty() && !found_none {
        return Err(format!("lsof failed: {}", ran.stderr.trim()));
    }
    Ok(parse_lsof(&ran.stdout))
}

fn parse_lsof(told: &str) -> BTreeMap<u16, Option<u32>> {
    let mut pids = BTreeMap::new();
    let mut of = None;
    for line in told.lines() {
        if let Some(pid) = line.strip_prefix('p') {
            of = pid.parse().ok();
        } else if let Some((_, port)) = line
            .strip_prefix('n')
            .and_then(|address| address.rsplit_once(':'))
            && let Ok(port) = port.parse()
        {
            pids.entry(port).or_insert(of);
        }
    }
    pids
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::net::TcpListener;

    use super::{PortHolder, parse_lsof, parse_tcp_table, told_by_lsof, who_listens};

    #[test]
    fn a_port_is_held_by_the_process_that_listens_on_it_until_it_closes_it() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = BTreeSet::from([port]);
        let held = who_listens(&asked).unwrap();
        assert!(
            matches!(&held[&port], PortHolder::Process { pid, command }
                if *pid == std::process::id() && !command.is_empty()),
            "{held:?}"
        );
        assert_eq!(who_listens(&BTreeSet::new()).unwrap(), BTreeMap::new());
        drop(listener);
        assert_eq!(who_listens(&asked).unwrap(), BTreeMap::new());
    }

    #[test]
    fn only_a_socket_that_listens_is_read_from_the_tables_of_linux() {
        let told = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:0FA0 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 41 1 0 100 0 0 10 0
   1: 0100007F:0FA1 0100007F:A1B2 01 00000000:00000000 00:00000000 00000000  1000        0 42 1 0 20 4 30 10 -1
   2: 00000000000000000000000000000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 43 1 0 100 0 0 10 0
";
        assert_eq!(
            parse_tcp_table(told),
            [(4000, String::from("41")), (8080, String::from("43"))]
        );
    }

    #[test]
    fn lsof_names_the_first_process_of_each_port_and_an_empty_answer_is_no_failure() {
        let told = "p70\nf5\nn*:4000\nf6\nn[::1]:4001\np71\nf5\nn127.0.0.1:4000\n";
        assert_eq!(
            parse_lsof(told),
            BTreeMap::from([(4000, Some(70)), (4001, Some(70))])
        );
        let dir = tempfile::tempdir().unwrap();
        let lsof = dir.path().join("lsof");
        crate::write_program(&lsof, "#!/bin/sh\nexit 1\n").unwrap();
        assert_eq!(told_by_lsof(&lsof), Ok(BTreeMap::new()));
        crate::write_program(&lsof, "#!/bin/sh\necho broken >&2\nexit 1\n").unwrap();
        assert!(told_by_lsof(&lsof).unwrap_err().contains("broken"));
    }

    #[test]
    fn a_long_command_is_cut_and_a_holder_out_of_sight_is_said_to_be_so() {
        let long = PortHolder::Process {
            pid: 7,
            command: "é".repeat(300),
        };
        let shown = long.to_string();
        assert!(shown.starts_with("process 7 (`é") && shown.ends_with("…`)"));
        assert!(PortHolder::OutOfSight.to_string().contains("cannot look"));
    }
}
