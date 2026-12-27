use jiff::SignedDuration;
use lane::shell_join;

use super::Peak;

const TIMES_THE_LONGEST: i32 = 3;
const MIB: u64 = 1 << 20;

pub struct Declared<'a> {
    pub name: &'a str,
    pub argv: &'a [String],
    pub longest: SignedDuration,
    pub peak: Option<Peak>,
    pub measure_with: &'a str,
    pub peaks_are_read: bool,
    pub left_out: usize,
}

pub fn measure_with(program: &str, argv: &[String]) -> String {
    format!("{program} job run -- {}", shell_join(argv))
}

fn limit_in_minutes(longest: SignedDuration) -> i64 {
    let limit = longest.saturating_mul(TIMES_THE_LONGEST);
    let whole = limit.as_mins();
    let is_more = limit > SignedDuration::from_mins(whole);
    whole + i64::from(is_more)
}

fn note(text: &str) -> String {
    text.lines()
        .map(|line| format!("    // {line}\n"))
        .collect()
}

impl Declared<'_> {
    pub fn lines(&self) -> String {
        let mut notes = String::new();
        if self.left_out > 0 {
            notes.push_str(&note(&super::left_out_in_words(self.left_out)));
        }
        let needed = match self.peak {
            Some(peak) => {
                if peak.counts_files {
                    notes.push_str(&note(
                        "The memory is the highest peak recorded, and counts the files the command read.",
                    ));
                }
                format!("Some({} << 20)", peak.bytes.div_ceil(MIB))
            }
            None => {
                let why = if self.peaks_are_read {
                    "wf has recorded no run of this as a job"
                } else {
                    "what wf recorded could not be read"
                };
                notes.push_str(&note(&format!(
                    "The memory is not known, as {why}. This measures it:\n{}",
                    self.measure_with
                )));
                String::from("None")
            }
        };
        let words: Vec<String> = self.argv.iter().map(|word| format!("{word:?}")).collect();
        format!(
            ".operator_job(wf::Run {{
{notes}    name: String::from({:?}),
    command: [{}].map(String::from).to_vec(),
    time_limit: wf::SignedDuration::from_mins({}),
    memory_max: None,
    memory_needed: {needed},
    slots: Vec::new(),
}})
",
            self.name,
            words.join(", "),
            limit_in_minutes(self.longest)
        )
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::limit_in_minutes;

    #[test]
    fn the_limit_is_three_times_the_longest_run_rounded_up_to_a_minute() {
        for (seconds, minutes) in [(20, 1), (21, 2), (40, 2), (600, 30), (601, 31)] {
            let longest = SignedDuration::from_secs(seconds);
            assert_eq!(limit_in_minutes(longest), minutes, "{seconds}");
        }
    }
}
