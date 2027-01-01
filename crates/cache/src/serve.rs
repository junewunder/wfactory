use std::io::{BufRead, Write};

use kept_results::Shelf;
use kept_results::wire::{Answers, Asks, Shared, VERSION, hear, say};

use crate::Error;
use crate::cache::Cache;
use crate::key::Key;
use crate::pages::Pages;

fn answered(answer: Result<Answers, Error>) -> Answers {
    answer.unwrap_or_else(|error| Answers::Trouble(error.to_string()))
}

fn shared_key(cache: &Cache, name: &str, shared: Vec<Shared>) -> Result<Key, Error> {
    let mut key = cache.key(name)?;
    for input in shared {
        key = match input {
            Shared::File { path, digest } => key.file_as_it_was(path, digest),
            Shared::Value { name, bytes } => key.value(&name, bytes),
        };
    }
    key.build()
}

#[doc = "Keeps results for the process at the other end, which is a `kept_results::Results` in a crate that has no wf. It ends when that process closes its end, and then gives up a page that process had claimed."]
pub fn serve(
    cache: &mut Cache,
    from: &mut impl BufRead,
    to: &mut impl Write,
) -> std::io::Result<()> {
    let key = match hear(from)? {
        None => return Ok(()),
        Some(Asks::Open {
            version: VERSION,
            name,
            shared,
        }) => shared_key(cache, &name, shared).map_err(|error| error.to_string()),
        Some(Asks::Open { version, .. }) => Err(format!(
            "this harness keeps results in version {VERSION} of wf's exchange and was asked in version {version}: pin kept-results and wf to the same commit and build the harness again"
        )),
        Some(_) => Err(String::from("the first thing asked must be to open")),
    };
    let key = match key {
        Ok(key) => key,
        Err(why) => return say(to, &Answers::Trouble(why)),
    };
    say(to, &Answers::Opened)?;
    let mut pages = Pages::of(cache, &key);
    while let Some(asks) = hear(from)? {
        let answer = answered(match asks {
            Asks::Open { .. } => Ok(Answers::Trouble(String::from("it is open already"))),
            Asks::Read { wanted } => pages.read(&wanted).map(Answers::Found),
            Asks::Claim { wait } => pages.claim(wait).map(Answers::Turn),
            Asks::Keep { made } => pages
                .keep(made)
                .map(|not_kept| not_kept.map_or(Answers::Kept, Answers::Trouble)),
        });
        say(to, &answer)?;
    }
    pages.keeps_what_was_wanted();
    Ok(())
}
