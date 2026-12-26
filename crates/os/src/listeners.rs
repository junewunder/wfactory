use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use crate::machine_folder::System;
use crate::run::ask;

const PROC: &str = "/proc";
const TCP_TABLES: [&str; 2] = ["/proc/net/tcp", "/proc/net/tcp6"];
const LISTENS: &str = "0A";
const INODE_COLUMN: usize = 9;
const LSOF: &str = "/usr/sbin/lsof";
const LSOF_ANSWERS_WITHIN: Duration = Duration::from_secs(5);
const LSOF_FOUND_NONE: Option<i32> = Some(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listeners {
    Nobody,
    Unnamed,
    Holding(Vec<Vec<u32>>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Listening<T> {
    at: IpAddr,
    held: T,
}

pub fn listeners_at(address: SocketAddr) -> Result<Listeners, String> {
    match System::HERE {
        System::Linux => listeners_in_proc(address),
        System::MacOs => listeners_told_by_lsof(Path::new(LSOF), address),
    }
}

fn answering<T>(all: Vec<Listening<T>>, asked: IpAddr) -> Vec<T> {
    let distance = |at: IpAddr| match (at.to_canonical(), asked) {
        (at, asked) if at == asked => Some(0),
        (IpAddr::V4(at), IpAddr::V4(_)) if at.is_unspecified() => Some(1),
        (IpAddr::V6(at), IpAddr::V6(_)) if at.is_unspecified() => Some(1),
        (IpAddr::V6(at), IpAddr::V4(_)) if at.is_unspecified() => Some(2),
        _ => None,
    };
    let nearest = all
        .iter()
        .filter_map(|listening| distance(listening.at))
        .min();
    all.into_iter()
        .filter(|listening| nearest.is_some() && distance(listening.at) == nearest)
        .map(|listening| listening.held)
        .collect()
}

fn listeners_in_proc(address: SocketAddr) -> Result<Listeners, String> {
    let mut all = Vec::new();
    for table in TCP_TABLES {
        match std::fs::read_to_string(table) {
            Ok(text) => all.extend(listening_in(&text, address.port())),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(format!("cannot read {table}: {error}")),
        }
    }
    let sockets = answering(all, address.ip());
    if sockets.is_empty() {
        return Ok(Listeners::Nobody);
    }
    let holders = holders_of(&sockets).map_err(|error| format!("cannot read {PROC}: {error}"))?;
    Ok(if holders.iter().any(Vec::is_empty) {
        Listeners::Unnamed
    } else {
        Listeners::Holding(holders)
    })
}

fn listening_in(table: &str, port: u16) -> Vec<Listening<u64>> {
    table
        .lines()
        .filter_map(|line| {
            let columns: Vec<&str> = line.split_whitespace().collect();
            let (at, its_port) = columns.get(1)?.split_once(':')?;
            let is_asked_for =
                *columns.get(3)? == LISTENS && u16::from_str_radix(its_port, 16).ok()? == port;
            is_asked_for.then_some(Listening {
                at: address_in_hex(at)?,
                held: columns.get(INODE_COLUMN)?.parse().ok()?,
            })
        })
        .collect()
}

fn address_in_hex(hex: &str) -> Option<IpAddr> {
    let bytes: Vec<u8> = (0..hex.len() / 8)
        .map(|word| u32::from_str_radix(hex.get(word * 8..word * 8 + 8)?, 16).ok())
        .collect::<Option<Vec<u32>>>()?
        .into_iter()
        .flat_map(u32::to_ne_bytes)
        .collect();
    if let Ok(v4) = <[u8; 4]>::try_from(bytes.as_slice()) {
        return Some(Ipv4Addr::from(v4).into());
    }
    let v6 = <[u8; 16]>::try_from(bytes.as_slice()).ok()?;
    Some(Ipv6Addr::from(v6).into())
}

fn holders_of(sockets: &[u64]) -> std::io::Result<Vec<Vec<u32>>> {
    let mut holders: BTreeMap<OsString, Vec<u32>> = sockets
        .iter()
        .map(|inode| (format!("socket:[{inode}]").into(), Vec::new()))
        .collect();
    for process in std::fs::read_dir(PROC)?.flatten() {
        let Some(pid) = process
            .file_name()
            .to_str()
            .and_then(|pid| pid.parse().ok())
        else {
            continue;
        };
        let opened = std::fs::read_dir(process.path().join("fd"));
        for fd in opened.into_iter().flatten().flatten() {
            let Ok(target) = std::fs::read_link(fd.path()) else {
                continue;
            };
            if let Some(pids) = holders.get_mut(target.as_os_str())
                && !pids.contains(&pid)
            {
                pids.push(pid);
            }
        }
    }
    Ok(holders.into_values().collect())
}

fn listeners_told_by_lsof(lsof: &Path, address: SocketAddr) -> Result<Listeners, String> {
    let port = format!("-iTCP:{}", address.port());
    let args: Vec<OsString> = ["-nP", "-w", "-a", &port, "-sTCP:LISTEN", "-Fptn"]
        .iter()
        .map(OsString::from)
        .collect();
    let ran = ask(lsof, &args, LSOF_ANSWERS_WITHIN).map_err(|error| error.why())?;
    let said = ran.stderr.trim();
    if !ran.succeeded() && !(ran.code == LSOF_FOUND_NONE && said.is_empty()) {
        return Err(format!("{} failed: {said}", lsof.display()));
    }
    let pids = answering(listening_told(&ran.stdout), address.ip());
    Ok(if pids.is_empty() {
        Listeners::Unnamed
    } else {
        Listeners::Holding(pids.into_iter().map(|pid| vec![pid]).collect())
    })
}

fn listening_told(told: &str) -> Vec<Listening<u32>> {
    let mut all = Vec::new();
    let (mut of, mut is_v6) = (None, false);
    for line in told.lines() {
        if let Some(pid) = line.strip_prefix('p') {
            of = pid.parse().ok();
        } else if let Some(kind) = line.strip_prefix('t') {
            is_v6 = kind == "IPv6";
        } else if let (Some(held), Some(name)) = (of, line.strip_prefix('n')) {
            let host = name.rsplit_once(':').map_or(name, |(host, _)| host);
            let at = match host.trim_matches(['[', ']']) {
                "*" if is_v6 => Some(Ipv6Addr::UNSPECIFIED.into()),
                "*" => Some(Ipv4Addr::UNSPECIFIED.into()),
                host => host.parse().ok(),
            };
            all.extend(at.map(|at| Listening { at, held }));
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, TcpListener};

    use super::{
        Listeners, Listening, answering, listeners_at, listeners_told_by_lsof, listening_in,
        listening_told,
    };

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn a_listening_process_is_named_and_a_port_that_was_let_go_is_nobodys() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        assert_eq!(
            listeners_at(at).unwrap(),
            Listeners::Holding(vec![vec![std::process::id()]])
        );
        drop(listener);
        assert!(!matches!(listeners_at(at).unwrap(), Listeners::Holding(_)));
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn only_the_sockets_that_listen_on_the_port_are_read_from_the_kernels_table() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 917 1 0 100 0 0 10 0
   1: 0100007F:1435 0100007F:A0A0 01 00000000:00000000 00:00000000 00000000  1000        0 918 1 0 20 4 30 10 -1
   2: 00000000:1436 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 919 1 0 100 0 0 10 0
   3: 00000000000000000000000001000000:1435 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 920 1 0 100 0 0 10 0
";
        let on = |at: &str, held| Listening { at: ip(at), held };
        assert_eq!(
            listening_in(table, 0x1435),
            [on("127.0.0.1", 917), on("::1", 920)]
        );
        assert_eq!(listening_in(table, 0x1436), [on("0.0.0.0", 919)]);
    }

    #[test]
    fn the_socket_nearest_to_the_address_answers_it() {
        let held = |ats: &[&str], asked: &str| {
            let all = ats.iter().map(|at| Listening {
                at: ip(at),
                held: (*at).to_owned(),
            });
            answering(all.collect(), ip(asked))
        };
        let everywhere = ["::", "0.0.0.0", "127.0.0.1"];
        assert_eq!(held(&everywhere, "127.0.0.1"), ["127.0.0.1"]);
        assert_eq!(held(&everywhere[..2], "127.0.0.1"), ["0.0.0.0"]);
        assert_eq!(held(&everywhere[..1], "127.0.0.1"), ["::"]);
        assert_eq!(held(&everywhere, "::1"), ["::"]);
        assert!(held(&["192.0.2.1", "0.0.0.0"], "::1").is_empty());
    }

    #[test]
    fn what_lsof_tells_names_each_process_and_where_it_listens() {
        let told = "p41\nf3\ntIPv4\nn127.0.0.1:5173\np42\nf7\ntIPv6\nn*:5173\nf8\ntIPv4\nn*:5173\np43\nf3\ntIPv6\nn[::1]:5173\n";
        let on = |at: &str, held| Listening { at: ip(at), held };
        assert_eq!(
            listening_told(told),
            [
                on("127.0.0.1", 41),
                on("::", 42),
                on("0.0.0.0", 42),
                on("::1", 43)
            ]
        );
    }

    #[test]
    fn an_lsof_that_finds_none_is_no_failure_and_one_that_fails_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let lsof = dir.path().join("lsof");
        let at = "127.0.0.1:5173".parse().unwrap();
        crate::write_program(&lsof, "#!/bin/sh\nexit 1\n").unwrap();
        assert_eq!(listeners_told_by_lsof(&lsof, at), Ok(Listeners::Unnamed));
        crate::write_program(&lsof, "#!/bin/sh\necho 'no access' >&2\nexit 1\n").unwrap();
        let why = listeners_told_by_lsof(&lsof, at).unwrap_err();
        assert!(why.ends_with("failed: no access"), "{why}");
    }
}
