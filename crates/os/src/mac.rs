use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::run::ask;
use crate::{Cores, Memory, MemoryPressure};

pub(crate) const ENV: &str = "/usr/bin/env";
const IN_ONE_LANGUAGE: &str = "LC_ALL=C";
const VM_STAT: &str = "/usr/bin/vm_stat";
const SYSCTL: &str = "/usr/sbin/sysctl";
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
const CAFFEINATE: &str = "/usr/bin/caffeinate";

const PAGE_SIZE: &str = "page size of";
const AVAILABLE_PAGES: [&str; 3] = ["Pages free:", "Pages inactive:", "Pages speculative:"];
const PRESSURE: &str = "kern.memorystatus_vm_pressure_level";

const LOGICAL_CORES: &str = "hw.logicalcpu";
const LOAD: &str = "vm.loadavg";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacPrograms {
    pub vm_stat: PathBuf,
    pub sysctl: PathBuf,
    pub sandbox_exec: PathBuf,
    pub caffeinate: PathBuf,
}

impl Default for MacPrograms {
    fn default() -> MacPrograms {
        MacPrograms {
            vm_stat: PathBuf::from(VM_STAT),
            sysctl: PathBuf::from(SYSCTL),
            sandbox_exec: PathBuf::from(SANDBOX_EXEC),
            caffeinate: PathBuf::from(CAFFEINATE),
        }
    }
}

impl MacPrograms {
    pub fn memory_available(&self, limit: Duration) -> Memory {
        match printed_by(&self.vm_stat, &[], limit) {
            Ok(text) => parse_vm_stat(&text),
            Err(why) => Memory::Unknown { why },
        }
    }

    pub(crate) fn memory_pressure(&self, limit: Duration) -> MemoryPressure {
        match printed_by(&self.sysctl, &["-n", PRESSURE], limit)
            .as_deref()
            .map(str::trim)
        {
            Ok("1") => MemoryPressure::Normal,
            Ok("2") => MemoryPressure::Warning,
            Ok("4") => MemoryPressure::Critical,
            _ => MemoryPressure::Unknown,
        }
    }

    pub fn cores(&self, limit: Duration) -> Cores {
        match printed_by(&self.sysctl, &["-n", LOGICAL_CORES, LOAD], limit) {
            Ok(text) => parse_sysctl(&text),
            Err(why) => Cores::Unknown { why },
        }
    }
}

fn printed_by(program: &Path, args: &[&str], limit: Duration) -> Result<String, String> {
    let words: Vec<OsString> = [IN_ONE_LANGUAGE.into(), program.into()]
        .into_iter()
        .chain(args.iter().map(OsString::from))
        .collect();
    let ran = ask(Path::new(ENV), &words, limit).map_err(|error| error.why())?;
    if ran.succeeded() {
        return Ok(ran.stdout);
    }
    let how = ran.code.map_or_else(
        || String::from("was ended by a signal"),
        |code| format!("exited with {code}"),
    );
    Err(format!(
        "{} {how}: {}",
        program.display(),
        ran.stderr.trim()
    ))
}

pub fn parse_vm_stat(text: &str) -> Memory {
    match available_bytes(text) {
        Ok(bytes) => Memory::Known { bytes },
        Err(why) => Memory::Unknown { why },
    }
}

fn available_bytes(text: &str) -> Result<u64, String> {
    let page_size = number_after(text, PAGE_SIZE)?;
    let mut pages = 0u64;
    for name in AVAILABLE_PAGES {
        pages = pages.saturating_add(number_after(text, name)?);
    }
    pages.checked_mul(page_size).ok_or_else(|| {
        format!("vm_stat gave {pages} pages of {page_size} bytes, which is too many")
    })
}

fn number_after(text: &str, name: &str) -> Result<u64, String> {
    let (line, value) = text
        .lines()
        .find_map(|line| Some((line, line.split_once(name)?.1)))
        .ok_or_else(|| format!("vm_stat has no {name:?} line"))?;
    let value = value.trim_start();
    let digits = value
        .find(|letter: char| !letter.is_ascii_digit())
        .map_or(value, |end| &value[..end]);
    digits
        .parse()
        .map_err(|_| format!("vm_stat gave {line:?}, which has no number after {name:?}"))
}

pub fn parse_sysctl(text: &str) -> Cores {
    let (count, load) = text.split_once('\n').unwrap_or((text, ""));
    let read = parse_logical_cores(count).and_then(|count| Ok((count, parse_vm_loadavg(load)?)));
    match read {
        Ok((count, load_one_minute)) => Cores::Known {
            count,
            load_one_minute,
        },
        Err(why) => Cores::Unknown { why },
    }
}

fn parse_logical_cores(text: &str) -> Result<usize, String> {
    text.trim()
        .parse()
        .ok()
        .filter(|count| *count > 0)
        .ok_or_else(|| {
            format!("sysctl gave {text:?} for {LOGICAL_CORES}, which is not a number of cores")
        })
}

pub fn parse_vm_loadavg(text: &str) -> Result<f64, String> {
    text.trim()
        .strip_prefix('{')
        .and_then(|loads| loads.strip_suffix('}'))
        .and_then(|loads| loads.split_whitespace().next())
        .and_then(|first| first.parse::<f64>().ok())
        .filter(|load| load.is_finite() && *load >= 0.0)
        .ok_or_else(|| {
            format!(
                "sysctl gave {text:?} for {LOAD}, which is not three loads such as {{ 2.01 2.19 2.20 }}"
            )
        })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{MacPrograms, parse_sysctl, parse_vm_loadavg, parse_vm_stat};
    use crate::{Cores, Memory, MemoryPressure, Os, Supervised};

    const FROM_VM_STAT: &str = "\
Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                               24859.
Pages active:                            531277.
Pages inactive:                          529574.
Pages speculative:                        27117.
Pages throttled:                              0.
Pages wired down:                        118204.
Pages purgeable:                           9312.
\"Translation faults\":                 402117730.
Pages copy-on-write:                   13220418.
File-backed pages:                       301882.
Anonymous pages:                         786086.
Pages stored in compressor:              410233.
Pages occupied by compressor:            151020.
";
    const AVAILABLE: Memory = Memory::Known {
        bytes: 9_528_115_200,
    };
    const FROM_SYSCTL: &str = "10\n{ 2.01 2.19 2.20 }\n";
    const CORES: Cores = Cores::Known {
        count: 10,
        load_one_minute: 2.01,
    };
    const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

    fn unknown(text: &str) -> String {
        match parse_vm_stat(text) {
            Memory::Unknown { why } => why,
            known => panic!("{known:?} from {text}"),
        }
    }

    #[test]
    fn available_is_the_free_inactive_and_speculative_pages_of_the_size_vm_stat_prints() {
        assert_eq!(parse_vm_stat(FROM_VM_STAT), AVAILABLE);
        let on_intel = FROM_VM_STAT.replace("16384", "4096");
        assert_eq!(parse_vm_stat(&on_intel).known(), Some(9_528_115_200 / 4));
    }

    #[test]
    fn a_vm_stat_without_a_line_or_its_number_is_unknown_with_the_lines_name() {
        for (name, number) in [
            ("page size of", "16384"),
            ("Pages free:", "24859"),
            ("Pages inactive:", "529574"),
            ("Pages speculative:", "27117"),
        ] {
            let without: String = FROM_VM_STAT
                .lines()
                .filter(|line| !line.contains(name))
                .flat_map(|line| [line, "\n"])
                .collect();
            let why = unknown(&without);
            assert!(why.contains("has no") && why.contains(name), "{why}");

            for no_number in ["", "many"] {
                let why = unknown(&FROM_VM_STAT.replace(number, no_number));
                assert!(why.contains("no number") && why.contains(name), "{why}");
            }
        }
    }

    #[test]
    fn the_one_minute_load_is_the_first_of_the_three_in_braces() {
        assert_eq!(parse_vm_loadavg("{ 2.01 2.19 2.20 }\n"), Ok(2.01));
        assert_eq!(parse_sysctl(FROM_SYSCTL), CORES);
    }

    #[test]
    fn a_load_that_cannot_be_read_is_unknown_with_its_text_never_zero() {
        for text in [
            "{ 2,01 2,19 2,20 }",
            "{ }",
            "",
            "2.01 2.19 2.20",
            "{ NaN 1 1 }",
        ] {
            let why = parse_vm_loadavg(text).unwrap_err();
            assert!(why.contains(&format!("{text:?}")), "{why}");
        }
    }

    #[test]
    fn a_count_of_cores_that_cannot_be_read_is_unknown_never_zero() {
        for count in ["", "0", "ten", "-1"] {
            match parse_sysctl(&format!("{count}\n{{ 2.01 2.19 2.20 }}\n")) {
                Cores::Unknown { why } => assert!(why.contains("hw.logicalcpu"), "{why}"),
                known => panic!("{known:?}"),
            }
        }
    }

    fn a_mac_where(vm_stat: &str, sysctl: &str) -> (tempfile::TempDir, MacPrograms) {
        let dir = tempfile::tempdir().unwrap();
        let programs = MacPrograms {
            vm_stat: dir.path().join("vm_stat"),
            sysctl: dir.path().join("sysctl"),
            ..MacPrograms::default()
        };
        for (program, script) in [(&programs.vm_stat, vm_stat), (&programs.sysctl, sysctl)] {
            crate::write_program(program, format!("#!/bin/sh\n{script}\n")).unwrap();
        }
        (dir, programs)
    }

    #[test]
    fn a_mac_reads_memory_pressure_from_sysctl_and_ignores_output_on_failure() {
        for (script, level) in [
            ("echo 1", MemoryPressure::Normal),
            ("echo 2", MemoryPressure::Warning),
            ("echo 4", MemoryPressure::Critical),
            ("echo garbage", MemoryPressure::Unknown),
            ("echo 4; exit 1", MemoryPressure::Unknown),
        ] {
            let (dir, mac) = a_mac_where(
                "exit 1",
                &format!(
                    r#"[ "$LC_ALL $*" = 'C -n kern.memorystatus_vm_pressure_level' ] || exit 1
{script}"#
                ),
            );
            let runner = Supervised::new()
                .admitting_apart_in(dir.path())
                .on_a_mac_with(mac);
            assert_eq!(runner.memory_pressure(), Some(level), "{script}");
        }
    }

    #[test]
    fn both_programs_are_asked_in_the_language_whose_numbers_are_read() {
        let (_dir, mac) = a_mac_where(
            &format!("[ \"$LC_ALL\" = C ] && cat <<'END'\n{FROM_VM_STAT}END"),
            &format!(
                "[ \"$LC_ALL $*\" = 'C -n hw.logicalcpu vm.loadavg' ] && cat <<'END'\n{FROM_SYSCTL}END"
            ),
        );
        assert_eq!(mac.memory_available(ANSWERS_WITHIN), AVAILABLE);
        assert_eq!(mac.cores(ANSWERS_WITHIN), CORES);
    }

    fn whys(mac: &MacPrograms, limit: Duration) -> [String; 2] {
        match (mac.memory_available(limit), mac.cores(limit)) {
            (Memory::Unknown { why: memory }, Cores::Unknown { why: cores }) => [memory, cores],
            known => panic!("{known:?}"),
        }
    }

    #[test]
    fn a_program_that_hangs_is_unknown_within_the_limit() {
        let (_dir, mac) = a_mac_where("exec sleep 60", "exec sleep 60");
        let began = crate::call_began();
        for why in whys(&mac, Duration::from_millis(100)) {
            assert!(why.contains("gave no answer within 100ms"), "{why}");
        }
        assert!(began.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn a_program_that_fails_or_is_missing_is_unknown_with_what_it_said_whatever_it_printed() {
        let (_dir, mac) = a_mac_where(
            &format!("cat <<'END'\n{FROM_VM_STAT}END\necho 'no access' >&2; exit 3"),
            &format!("cat <<'END'\n{FROM_SYSCTL}END\necho 'no access' >&2; exit 3"),
        );
        for why in whys(&mac, ANSWERS_WITHIN) {
            assert!(why.ends_with("exited with 3: no access"), "{why}");
        }
        let nowhere = MacPrograms {
            vm_stat: "/nonexistent/vm_stat".into(),
            sysctl: "/nonexistent/sysctl".into(),
            ..MacPrograms::default()
        };
        for why in whys(&nowhere, ANSWERS_WITHIN) {
            assert!(why.contains("exited with 127"), "{why}");
        }
    }
}
