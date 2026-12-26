use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::ops::RangeInclusive;
use std::path::Path;

use jiff::Timestamp;
use os::PortHolder;
use rusqlite::{Connection, params};
use serde::Serialize;
use store::Store;

use crate::Error;
use crate::dev_server::DevServer;

const HOST: &str = "localhost";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldPort {
    Refuse,
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AskedPort {
    pub(crate) env: String,
    pub(crate) from: RangeInclusive<u16>,
}

impl AskedPort {
    pub(crate) fn refused(&self, earlier: &[AskedPort]) -> Option<String> {
        let AskedPort { env, from } = self;
        let is_a_name = env.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && env.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !is_a_name {
            return Some(format!(
                "asks for a port in the environment variable {env:?}: name it with ASCII letters, digits and underscores, and no digit first"
            ));
        }
        if earlier.iter().any(|earlier| earlier.env == *env) {
            return Some(format!(
                "asks for two ports in {env}: give each a variable of its own"
            ));
        }
        (from.is_empty() || from.contains(&0)).then(|| {
            format!(
                "asks for {env} from {} to {}, which holds no port to give or the port 0: give the lowest port first, such as 4000..=4099",
                from.start(),
                from.end()
            )
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DevServerPort {
    pub env: String,
    pub port: u16,
    pub address: String,
}

impl DevServerPort {
    fn new(env: String, port: u16) -> DevServerPort {
        DevServerPort {
            env,
            port,
            address: format!("{HOST}:{port}"),
        }
    }
}

pub(crate) fn addresses_in_words(ports: &[DevServerPort]) -> String {
    let each: Vec<String> = ports
        .iter()
        .map(|kept| format!("{} ({})", kept.address, kept.env))
        .collect();
    match each.as_slice() {
        [] => String::new(),
        [one] => format!(" Its address is {one}."),
        several => format!(" Its addresses are {}.", several.join(", ")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    port: u16,
    checkout: String,
    server: String,
    env: String,
}

fn all_kept(conn: &Connection) -> Result<Vec<Kept>, Error> {
    Ok(conn
        .prepare("SELECT port, checkout, server, env FROM dev_server_port ORDER BY port")?
        .query_map([], |row| {
            Ok(Kept {
                port: row.get(0)?,
                checkout: row.get(1)?,
                server: row.get(2)?,
                env: row.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

pub(crate) fn kept_for(
    store: &Store,
    checkout: &Path,
    server: &DevServer,
) -> Result<Vec<DevServerPort>, Error> {
    if server.asked_ports().is_empty() {
        return Ok(Vec::new());
    }
    let checkout = checkout.to_string_lossy();
    let all = all_kept(store.sql()?)?;
    Ok(server
        .asked_ports()
        .iter()
        .filter_map(|asked| {
            all.iter().find(|kept| {
                kept.checkout == checkout && kept.server == server.name() && kept.env == asked.env
            })
        })
        .map(|kept| DevServerPort::new(kept.env.clone(), kept.port))
        .collect())
}

fn is_gone(checkout: &str) -> bool {
    std::fs::metadata(checkout).is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

pub(crate) struct PortsWanted<'a> {
    pub(crate) server: &'a DevServer,
    pub(crate) named: &'a [DevServer],
    pub(crate) checkout: &'a Path,
    pub(crate) listening: &'a BTreeMap<u16, PortHolder>,
    pub(crate) held: HeldPort,
    pub(crate) now: Timestamp,
}

impl PortsWanted<'_> {
    pub(crate) fn give(&self, store: &mut Store) -> Result<Vec<DevServerPort>, Error> {
        let change = store.change()?;
        let checkout = self.checkout.to_string_lossy().into_owned();
        let (mut kept, mut let_go): (Vec<Kept>, Vec<Kept>) = all_kept(change.sql())?
            .into_iter()
            .partition(|kept| self.stays(kept, &checkout));
        let mut given = Vec::new();
        let mut ports = Vec::new();
        for asked in self.server.asked_ports() {
            let own = kept.iter().position(|kept| {
                kept.checkout == checkout
                    && kept.server == self.server.name()
                    && kept.env == asked.env
            });
            if let Some(own) = own {
                let port = kept[own].port;
                match (self.listening.get(&port), self.held) {
                    (None, _) => {
                        ports.push(DevServerPort::new(asked.env.clone(), port));
                        continue;
                    }
                    (Some(holder), HeldPort::Refuse) => {
                        return Err(Error::PortHeld {
                            server: self.server.name().to_owned(),
                            env: asked.env.clone(),
                            port,
                            holder: holder.clone(),
                        });
                    }
                    (Some(_), HeldPort::Replace) => let_go.push(kept.remove(own)),
                }
            }
            let port = self.free_port(asked, &kept)?;
            let new = Kept {
                port,
                checkout: checkout.clone(),
                server: self.server.name().to_owned(),
                env: asked.env.clone(),
            };
            kept.push(new.clone());
            given.push(new);
            ports.push(DevServerPort::new(asked.env.clone(), port));
        }
        record(change, &let_go, &given, self.now)?;
        Ok(ports)
    }

    fn stays(&self, kept: &Kept, checkout: &str) -> bool {
        if kept.checkout != checkout {
            return !is_gone(&kept.checkout);
        }
        let asked = self
            .named
            .iter()
            .filter(|server| server.name() == kept.server)
            .flat_map(DevServer::asked_ports)
            .find(|asked| asked.env == kept.env);
        asked.is_some_and(|asked| {
            kept.server != self.server.name() || asked.from.contains(&kept.port)
        })
    }

    fn free_port(&self, asked: &AskedPort, kept: &[Kept]) -> Result<u16, Error> {
        let mut held = Vec::new();
        for port in asked.from.clone() {
            let by = match (
                kept.iter().find(|kept| kept.port == port),
                self.listening.get(&port),
            ) {
                (None, None) => return Ok(port),
                (Some(kept), _) => format!("the checkout {} for {}", kept.checkout, kept.server),
                (None, Some(holder)) => holder.to_string(),
            };
            held.push(format!("{port} is held by {by}"));
        }
        Err(Error::NoFreePort {
            server: self.server.name().to_owned(),
            env: asked.env.clone(),
            first: *asked.from.start(),
            last: *asked.from.end(),
            held,
        })
    }
}

fn record(
    change: store::Change<'_>,
    let_go: &[Kept],
    given: &[Kept],
    now: Timestamp,
) -> Result<(), Error> {
    for kept in let_go {
        change.sql().execute(
            "DELETE FROM dev_server_port WHERE port = ?1",
            params![kept.port],
        )?;
    }
    for kept in given {
        change.sql().execute(
            "INSERT INTO dev_server_port (port, checkout, server, env, given_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                kept.port,
                kept.checkout,
                kept.server,
                kept.env,
                now.as_millisecond()
            ],
        )?;
    }
    change.commit()?;
    for kept in let_go {
        tracing::info!(
            name: "dev_server.port_let_go",
            port = kept.port,
            of_checkout = kept.checkout,
            of_server = kept.server,
            env = kept.env,
            "dev_server.port_let_go"
        );
    }
    for kept in given {
        tracing::info!(
            name: "dev_server.port_given",
            port = kept.port,
            env = kept.env,
            "dev_server.port_given"
        );
    }
    Ok(())
}
