use std::path::Path;

use cache::{Changed, EntryRow, Input, InputKind, Trust};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Serialize;
use store::Store;

use crate::cli::CacheCommand;
use crate::output::{Output, Render};

const SHORT_KEY: usize = 12;

#[derive(Debug, Serialize)]
pub struct Shown {
    pub key: String,
    pub name: Option<String>,
    pub state: String,
    pub trust: Option<Trust>,
    pub used_at: Option<Timestamp>,
    pub page: Option<String>,
}

impl Shown {
    fn of(row: &EntryRow) -> Shown {
        Shown {
            key: row.key.clone(),
            name: row.recorded.as_ref().map(|recorded| recorded.name.clone()),
            state: row.state.to_string(),
            trust: row.recorded.as_ref().map(cache::Recorded::trust),
            used_at: row.used_at,
            page: row.page().map(str::to_owned),
        }
    }

    fn short(&self) -> &str {
        &self.key[..SHORT_KEY.min(self.key.len())]
    }

    fn state_line(&self) -> String {
        let page = self
            .page
            .as_ref()
            .map(|page| format!("page {page} of many small results, "));
        let page = page.unwrap_or_default();
        match self.used_at {
            Some(used) => format!("{page}{}, last used {}", self.state, day_time(used)),
            None => format!("{page}{}", self.state),
        }
    }
}

pub(crate) fn day_time(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

fn trust_words(trust: Option<Trust>) -> &'static str {
    match trust {
        Some(Trust::Fenced) => "fenced: wf ran it where it could read only its key's inputs",
        Some(Trust::HashedByWf) => "all of its key hashed by wf",
        Some(Trust::PartlyStated) => "part of its key stated by its caller, not hashed by wf",
        None => "its inputs were not recorded",
    }
}

#[derive(Debug, Serialize)]
pub struct CacheList {
    pub entries: Vec<Shown>,
}

impl Render for CacheList {
    fn human(&self) -> String {
        if self.entries.is_empty() {
            return String::from("the cache holds no entries\n");
        }
        let width = self
            .entries
            .iter()
            .map(|entry| entry.name.as_deref().map_or(0, str::len))
            .max()
            .unwrap_or(0);
        let mut text = String::new();
        for entry in &self.entries {
            text.push_str(&format!(
                "{}  {:width$}  {}; {}\n",
                entry.short(),
                entry.name.as_deref().unwrap_or("-"),
                entry.state_line(),
                trust_words(entry.trust),
            ));
        }
        text
    }
}

#[derive(Debug, Serialize)]
pub struct CacheWhy {
    pub name: String,
    pub newest: Shown,
    pub last_entry: Option<Shown>,
    pub changed: Vec<Changed>,
}

fn kind_word(kind: InputKind) -> &'static str {
    match kind {
        InputKind::Content => "file",
        InputKind::Entry => "entry",
        InputKind::Value => "value",
        InputKind::Path => "path",
    }
}

fn input_words(input: &Input) -> String {
    match &input.shown {
        Some(shown) => format!("{} {} ({shown:?})", kind_word(input.kind), input.name),
        None => format!("{} {}", kind_word(input.kind), input.name),
    }
}

fn change_line(changed: &Changed) -> String {
    match changed {
        Changed::Differs { was, now } => match now.kind {
            InputKind::Content => format!("file {}: its content changed", now.name),
            InputKind::Entry => format!(
                "entry {}: its key changed from {} to {}",
                now.name,
                &was.digest[..SHORT_KEY.min(was.digest.len())],
                &now.digest[..SHORT_KEY.min(now.digest.len())]
            ),
            InputKind::Value | InputKind::Path => match (&was.shown, &now.shown) {
                (Some(was), Some(now_shown)) => format!(
                    "{} {}: was {was:?}, is now {now_shown:?}",
                    kind_word(now.kind),
                    now.name
                ),
                _ => format!("{} {}: its bytes changed", kind_word(now.kind), now.name),
            },
        },
        Changed::Added { now } => format!("added: {}", input_words(now)),
        Changed::Dropped { was } => format!("dropped: {}", input_words(was)),
    }
}

impl Render for CacheWhy {
    fn human(&self) -> String {
        let newest = format!("{} ({})", self.newest.short(), self.newest.state_line());
        if self.last_entry.is_none() && self.newest.page.is_some() {
            return format!(
                "{newest} depends on what every key named {} that wf recorded does: a result in it that was made again had an item that changed, or was not wanted for two weeks\n",
                self.name
            );
        }
        let Some(last) = &self.last_entry else {
            return format!(
                "{newest} is the only key named {} that wf recorded: there is no earlier entry to compare it with\n",
                self.name
            );
        };
        let mut text = format!(
            "the newest key named {}, {newest}, differs from {} ({}) in:\n",
            self.name,
            last.short(),
            last.state_line()
        );
        if self.changed.is_empty() {
            text.push_str("  nothing its recorded inputs show: the two were keyed differently, such as by an earlier version of wf\n");
        }
        for changed in &self.changed {
            text.push_str(&format!("  {}\n", change_line(changed)));
        }
        text
    }
}

pub fn serve(state_dir: &Path) -> anyhow::Result<()> {
    let mut cache = cache::Cache::open(state_dir)?;
    cache::serve(
        &mut cache,
        &mut std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
    )?;
    Ok(())
}

pub fn execute(command: &CacheCommand, store: &mut Store, out: Output) -> anyhow::Result<()> {
    match command {
        CacheCommand::Serve => anyhow::bail!("cache serve is answered before the state is opened"),
        CacheCommand::List => out.show(&CacheList {
            entries: cache::entries_in(store.sql()?, None)?
                .iter()
                .map(Shown::of)
                .collect(),
        }),
        CacheCommand::Why { name } => {
            let Some(why) = cache::why(store.sql()?, name)? else {
                anyhow::bail!(
                    "no cache key named {name:?} is recorded: wf cache list shows the names it holds"
                );
            };
            out.show(&CacheWhy {
                name: name.clone(),
                newest: Shown::of(&why.newest),
                last_entry: why.last_entry.as_ref().map(Shown::of),
                changed: why.changed,
            })
        }
    }
}
