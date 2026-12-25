use std::ffi::{CStr, OsStr, OsString, c_char, c_ulong};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const AT_EXECFN: c_ulong = 31;
const ASKS_FOR_NO_SERVICE: [&str; 3] = ["--version", "--help", "-h"];
const STARTS: [&str; 3] = ["start", "restart", "reload-or-restart"];
const OF_NO_SERVICE: [&str; 7] = [
    ".mount", ".path", ".scope", ".slice", ".socket", ".target", ".timer",
];

unsafe extern "C" {
    fn getauxval(what: c_ulong) -> c_ulong;
}

fn started_as() -> PathBuf {
    let name = unsafe { CStr::from_ptr(getauxval(AT_EXECFN) as *const c_char) };
    PathBuf::from(OsStr::from_bytes(name.to_bytes()))
}

fn in_the_counters_folder(mut program: PathBuf) -> PathBuf {
    let folder = |program: &Path| program.parent().map(PathBuf::from).unwrap_or_default();
    while !folder(&program).join("real").is_dir()
        && let Ok(linked) = std::fs::read_link(&program)
    {
        program = folder(&program).join(linked);
    }
    program
}

fn is_an_option(word: &OsStr) -> bool {
    word.as_bytes().starts_with(b"-")
}

fn is_one_of(words: &[&str], word: &OsStr) -> bool {
    words.iter().any(|one| word == *one)
}

fn services_started(starter: &OsStr, words: &[OsString]) -> usize {
    if starter == "systemd-run" {
        let asks = words
            .iter()
            .take_while(|word| is_an_option(word) && *word != "--")
            .any(|word| is_one_of(&ASKS_FOR_NO_SERVICE, word));
        return usize::from(!asks);
    }
    let mut named = words.iter().filter(|word| !is_an_option(word));
    if !named.next().is_some_and(|verb| is_one_of(&STARTS, verb)) {
        return 0;
    }
    named
        .filter(|unit| {
            let unit = unit.as_bytes();
            !OF_NO_SERVICE
                .iter()
                .any(|kind| unit.ends_with(kind.as_bytes()))
        })
        .count()
}

fn main() -> ExitCode {
    let started_as = in_the_counters_folder(started_as());
    let folder = started_as.parent().unwrap_or(Path::new("."));
    let starter = started_as.file_name().unwrap_or_default();
    let mut words = std::env::args_os();
    let called = words.next().unwrap_or_default();
    let words: Vec<OsString> = words.collect();
    let started = services_started(starter, &words);
    if started > 0
        && let Ok(mut calls) = OpenOptions::new()
            .append(true)
            .create(true)
            .open(folder.join("calls"))
    {
        let _ = calls.write_all("started\n".repeat(started).as_bytes());
    }
    let link = folder.join("real").join(starter);
    let error = match std::fs::read_link(&link) {
        Ok(real) => Command::new(real).arg0(called).args(words).exec(),
        Err(error) => error,
    };
    eprintln!(
        "cannot run what {} names, which test_services::Counter::in_folder links: {error}",
        link.display()
    );
    ExitCode::from(127)
}
