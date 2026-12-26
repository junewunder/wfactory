use std::path::Path;

use wf::report::shell::{GoesOn, Ran, only_reads, program_named, read_command};

use super::known::is_the_same;

const READ_AS_WRITTEN: &str = "-_./:=+,@% ";
pub const SHELLS_OF_A_SESSION: [&str; 3] = ["bash", "zsh", "sh"];
const USUAL_SHELL: &str = "bash";
const LEAVES_THE_SHELLS_CARE: &str = "disown";
const CLOSES_WHAT_BEGAN_EARLIER: [&str; 3] = ["done", "fi", "esac"];
const ENDS_SOON: [&str; 15] = [
    ":", "chmod", "cp", "date", "exit", "export", "kill", "ln", "mkdir", "mv", "printf", "rm",
    "tee", "touch", "}",
];
const MAY_READ_FOR_EVER: [&str; 2] = ["tail", "sleep"];
const READS_FOR_EVER: [&str; 5] = ["-f", "-F", "--follow", "--retry", "infinity"];
const STARTS_A_JOB: [&str; 2] = ["run", "start"];

pub fn is_a_job_line(ran: &Ran) -> bool {
    ran.args
        .windows(2)
        .any(|pair| pair[0] == "job" && STARTS_A_JOB.contains(&pair[1].as_str()))
}

pub fn behind_the_job_line(
    line: &str,
    command: &str,
    heavy: &[&Ran],
    shell: &str,
) -> Option<String> {
    let command = command.trim();
    if let [only] = heavy
        && is_one_plain_command(command, only)
    {
        return Some(format!("{line} {command}"));
    }
    let (mut sent, rest) = sent_to_the_background(command);
    let last = sent.pop_if(|_| rest.trim().is_empty());
    let mut script = last
        .as_ref()
        .map_or(command, |last| last.up_to_it)
        .trim()
        .to_owned();
    if sent.iter().any(|sent| sent.runs_one_of(heavy)) {
        let can_wait = sent.iter().all(|sent| sent.ends_by_itself(heavy))
            && !read_command(command, Path::new("/"))
                .ran
                .iter()
                .any(|found| found.ran.program == LEAVES_THE_SHELLS_CARE);
        if !can_wait {
            return None;
        }
        script.push_str("\nwf_code=$?; wait; exit \"$wf_code\"");
    }
    let shell = if SHELLS_OF_A_SESSION.contains(&program_named(shell).as_str()) {
        shell
    } else {
        USUAL_SHELL
    };
    let words = [shell, "-c", &script].map(String::from);
    let then = if last.is_some() { " &" } else { "" };
    Some(format!("{line} {}{then}", lane::shell_join(&words)))
}

pub fn is_plain(text: &str) -> bool {
    text.chars()
        .all(|letter| letter.is_ascii_alphanumeric() || READ_AS_WRITTEN.contains(letter))
}

fn is_one_plain_command(command: &str, only: &Ran) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    is_plain(command)
        && words.split_first().is_some_and(|(program, args)| {
            program_named(program) == only.program && args == only.args
        })
}

struct Sent<'a> {
    up_to_it: &'a str,
    list: &'a str,
    from_a_subshell: bool,
}

impl Sent<'_> {
    fn runs_one_of(&self, heavy: &[&Ran]) -> bool {
        read_command(self.list, Path::new("/"))
            .ran
            .iter()
            .any(|found| is_one_of(&found.ran, heavy))
    }

    fn ends_by_itself(&self, heavy: &[&Ran]) -> bool {
        let reading = read_command(self.list, Path::new("/"));
        let after_the_last_heavy_one = reading
            .ran
            .iter()
            .rposition(|found| is_one_of(&found.ran, heavy))
            .map_or(0, |at| at + 1);
        !self.from_a_subshell
            && reading.unread.is_empty()
            && reading
                .loops
                .iter()
                .all(|found| found.goes_on == GoesOn::ThroughAList)
            && reading.ran[after_the_last_heavy_one..]
                .iter()
                .all(|found| ends_soon(&found.ran))
    }
}

fn is_one_of(ran: &Ran, heavy: &[&Ran]) -> bool {
    heavy.iter().any(|heavy| is_the_same(heavy, ran))
}

fn ends_soon(ran: &Ran) -> bool {
    let args: Vec<&str> = ran.args.iter().map(String::as_str).collect();
    let program = ran.program.as_str();
    let reads_for_ever =
        MAY_READ_FOR_EVER.contains(&program) && args.iter().any(|arg| READS_FOR_EVER.contains(arg));
    ENDS_SOON.contains(&program)
        || CLOSES_WHAT_BEGAN_EARLIER.contains(&program)
        || (only_reads(program, &args) && !reads_for_ever)
}

pub fn sends_to_the_background(text: &str) -> bool {
    !sent_to_the_background(text).0.is_empty()
}

fn sent_to_the_background(command: &str) -> (Vec<Sent<'_>>, &str) {
    let mut sent = Vec::new();
    let mut from = 0;
    let mut list_from = 0;
    let mut subshells = 0_usize;
    let mut braces = 0_usize;
    let mut quote = None;
    let mut before = ' ';
    let mut last_mark = ' ';
    let mut letters = command.char_indices().peekable();
    while let Some((at, letter)) = letters.next() {
        match (quote, letter) {
            (None | Some('"'), '\\') => {
                letters.next();
            }
            (Some(open), _) if open == letter => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(letter),
            (None, '(') => subshells += 1,
            (None, ')') => subshells = subshells.saturating_sub(1),
            (None, '{') => braces += 1,
            (None, '}') => braces = braces.saturating_sub(1),
            (None, ';' | '\n') => {
                let goes_on = letter == '\n' && matches!(last_mark, '&' | '|');
                if subshells == 0 && braces == 0 && !goes_on {
                    list_from = at + 1;
                }
            }
            (None, '&') => {
                let next = letters.peek().map(|(_, next)| *next);
                let stands_alone =
                    !matches!(before, '&' | '>' | '<' | '|') && !matches!(next, Some('&' | '>'));
                if stands_alone {
                    let list = &command[list_from..at];
                    let closes = list
                        .split_whitespace()
                        .next()
                        .is_some_and(|word| CLOSES_WHAT_BEGAN_EARLIER.contains(&word));
                    sent.push(Sent {
                        up_to_it: &command[..at],
                        list: if closes { &command[from..at] } else { list },
                        from_a_subshell: subshells > 0,
                    });
                    from = at + 1;
                    list_from = from;
                }
            }
            (None, _) => {}
        }
        before = letter;
        if !letter.is_whitespace() {
            last_mark = letter;
        }
    }
    (sent, &command[from..])
}
