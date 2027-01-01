mod longest_line;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use wf::clap::{Arg, ArgMatches, Command};
use wf::{Cache, Cx, Factory, Got, Hand, Outcome, Stop, Unit, json};

pub const ANALYSER: &str = "line-counter 1";
pub const NOTHING_TO_WORK: &str = "this factory shows a factory's own command keeping its results in the cache, and works no unit";

fn main() -> ExitCode {
    Factory::new("cache-factory")
        .built_from("examples/cache-factory/Cargo.toml", env!("CARGO_BIN_NAME"))
        .program("unit", works_nothing)
        .command(
            Command::new("count")
                .about("Count the lines of each file in a folder, kept in the cache under the folder's content")
                .arg(Arg::new("sources").long("sources").required(true))
                .arg(Arg::new("out").long("out").required(true)),
            count,
        )
        .command(
            Command::new("total")
                .about("Add up the counts a count copied to a folder, kept in the cache under that count's entry")
                .arg(Arg::new("counts").long("counts").required(true))
                .arg(Arg::new("out").long("out").required(true)),
            total,
        )
        .command(
            Command::new("longest")
                .about("Say how long the longest line of each file in a folder is, and measure only the files that changed")
                .arg(Arg::new("sources").long("sources").required(true)),
            longest,
        )
        .main(wf::revision!())
}

fn works_nothing(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from(NOTHING_TO_WORK),
    })
}

fn path_arg(matches: &ArgMatches, name: &str) -> PathBuf {
    PathBuf::from(matches.get_one::<String>(name).map_or("", String::as_str))
}

fn slow() {
    let millis = std::env::var("CACHE_FACTORY_SLOW_MS")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);
    std::thread::sleep(Duration::from_millis(millis));
}

fn count(matches: &ArgMatches, hand: &mut Hand<'_>) -> wf::anyhow::Result<()> {
    let (sources, out) = (path_arg(matches, "sources"), path_arg(matches, "out"));
    let mut cache = Cache::open(hand.state_dir())?;
    let key = cache
        .key("line counts")?
        .file(&sources)
        .value("analyser", ANALYSER)
        .build()?;
    let got = cache.get_or_build(&key, &out, |scratch, out| {
        count_into(&sources, scratch, out)
    })?;
    shown(hand, got, key.hex())
}

fn count_into(sources: &Path, scratch: &Path, out: &Path) -> wf::anyhow::Result<()> {
    let mut names: Vec<_> = std::fs::read_dir(sources)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<_, _>>()?;
    names.sort();
    for name in names {
        let done = scratch.join(&name);
        if !done.exists() {
            slow();
            let lines = std::fs::read_to_string(sources.join(&name))?
                .lines()
                .count();
            let writing = scratch.join(".writing");
            std::fs::write(&writing, lines.to_string())?;
            std::fs::rename(&writing, &done)?;
        }
        std::fs::copy(&done, out.join(&name))?;
    }
    Ok(())
}

fn total(matches: &ArgMatches, hand: &mut Hand<'_>) -> wf::anyhow::Result<()> {
    let (counts, out) = (path_arg(matches, "counts"), path_arg(matches, "out"));
    let mut cache = Cache::open(hand.state_dir())?;
    let key = cache.key("total")?.depends_on_copy(&counts).build()?;
    let got = cache.get_or_build(&key, &out, |_, out| -> wf::anyhow::Result<()> {
        let mut sum = 0_usize;
        for entry in std::fs::read_dir(&counts)? {
            let path = entry?.path();
            if path.file_name() != Some(std::ffi::OsStr::new(wf::COPIED_KEY_FILE)) {
                sum += std::fs::read_to_string(path)?.trim().parse::<usize>()?;
            }
        }
        std::fs::write(out.join("total"), sum.to_string())?;
        Ok(())
    })?;
    shown(hand, got, key.hex())
}

fn longest(matches: &ArgMatches, hand: &mut Hand<'_>) -> wf::anyhow::Result<()> {
    let sources = longest_line::sources(&path_arg(matches, "sources"))?;
    let mut cache = Cache::open(hand.state_dir())?;
    let shared = cache
        .key(longest_line::KEPT_AS)?
        .value("measure", longest_line::MEASURE)
        .build()?;
    let got = cache.get_or_build_each(&shared, &sources, |sources| {
        wf::anyhow::Ok(sources.iter().map(longest_line::of).collect())
    })?;
    hand.show(
        &longest_line::report(&sources, &got.results, got.made),
        &json!({ "longest": got.results, "made": got.made, "not_kept": got.not_kept }),
    )
}

fn shown(hand: &Hand<'_>, got: Got, key: &str) -> wf::anyhow::Result<()> {
    let said = match got {
        Got::Hit => "hit",
        Got::Built => "built",
    };
    hand.show(
        &format!("{said} {key}"),
        &json!({ "got": said, "key": key }),
    )
}
