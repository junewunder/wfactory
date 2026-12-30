use jiff::SignedDuration;
use jobs::bytes_in_words;
use lane::shell_join;
use repo_checks::Script;

use super::chosen::place;

const TIMES_THE_TIME: i32 = 3;
const LEAST_LIMIT: SignedDuration = SignedDuration::from_mins(5);
const MEMORY_MARGIN_IS_ONE_IN: u64 = 4;
const MIB: u64 = 1 << 20;
const MEMORY_STEP: u64 = 64 * MIB;
const LEAST_NEED: u64 = 256 * MIB;

pub fn margins() -> String {
    format!(
        "The time limit is {TIMES_THE_TIME} times what the run took, rounded up to a minute and at least {LEAST_LIMIT:#}. The memory need is the most the run held and 1/{MEMORY_MARGIN_IS_ONE_IN} more, rounded up to {} and at least {}",
        bytes_in_words(MEMORY_STEP),
        bytes_in_words(LEAST_NEED)
    )
}

pub fn argv(script: &Script) -> Vec<String> {
    let in_a_shell = |text: String| ["sh", "-c", &text].map(str::to_owned).to_vec();
    if script.directory != "." {
        let directory = shell_join(&[format!("./{}", script.directory)]);
        return in_a_shell(format!("cd {directory} && {}", script.command));
    }
    let words: Vec<String> = script
        .command
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if shell_join(&words) == script.command {
        words
    } else {
        in_a_shell(script.command.clone())
    }
}

fn limit_in_minutes(took: SignedDuration) -> i64 {
    let limit = took.saturating_mul(TIMES_THE_TIME).max(LEAST_LIMIT);
    let whole = limit.as_mins();
    if limit > SignedDuration::from_mins(whole) {
        whole + 1
    } else {
        whole
    }
}

fn need_in_mib(memory: u64) -> u64 {
    memory
        .saturating_add(memory.div_ceil(MEMORY_MARGIN_IS_ONE_IN))
        .max(LEAST_NEED)
        .div_ceil(MEMORY_STEP)
        * (MEMORY_STEP / MIB)
}

pub fn operator_check(script: &Script, took: SignedDuration, memory: Option<u64>) -> String {
    let words: Vec<String> = argv(script)
        .iter()
        .map(|word| format!("{word:?}"))
        .collect();
    let need = memory.map_or_else(
        || String::from("None"),
        |memory| format!("Some({} << 20)", need_in_mib(memory)),
    );
    format!(
        ".operator_check(wf::RunCheck {{
    name: String::from({:?}),
    command: [{}].map(String::from).to_vec(),
    time_limit: wf::SignedDuration::from_mins({}),
    memory_max: None,
    memory_needed: {need},
    slots: Vec::new(),
    keyed: None,
    red_at_base: None,
    must_run_tests: wf::MustRunTests::OnATarget,
}})
",
        place(script),
        words.join(", "),
        limit_in_minutes(took)
    )
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;
    use repo_checks::Script;

    use super::{argv, limit_in_minutes, need_in_mib};

    #[test]
    fn a_plain_command_starts_without_a_shell_and_any_other_from_the_top_with_one() {
        for (command, directory, expected) in [
            ("make tests", ".", &["make", "tests"][..]),
            ("make 'a b'", ".", &["sh", "-c", "make 'a b'"]),
            (
                "npm run lint",
                "my web",
                &["sh", "-c", "cd './my web' && npm run lint"],
            ),
        ] {
            let script = Script {
                name: String::new(),
                runs: Vec::new(),
                commands: Vec::new(),
                command: command.to_owned(),
                directory: directory.to_owned(),
                file: String::from("made-up"),
                needs: Vec::new(),
                calls: Vec::new(),
                advice: None,
                guides: Vec::new(),
                in_ci: repo_checks::AsInCi::default(),
            };
            assert_eq!(argv(&script), expected, "{command}");
        }
    }

    #[test]
    fn the_limit_and_the_need_leave_the_stated_margin_over_what_was_measured() {
        for (secs, mins) in [(0, 5), (100, 5), (101, 6), (1200, 60)] {
            assert_eq!(limit_in_minutes(SignedDuration::from_secs(secs)), mins);
        }
        for (held, need) in [(0, 256), (200, 256), (205, 320), (4096, 5120)] {
            assert_eq!(need_in_mib(held << 20), need, "{held}");
        }
    }
}
