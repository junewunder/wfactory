use wf::report::shell::{Ran, Variables, everything_ran, pipelines, program_named};

const READ_AS_WRITTEN: &str = "-_./:=+,@% ";
const SHELLS_OF_A_SESSION: [&str; 3] = ["bash", "zsh", "sh"];
const USUAL_SHELL: &str = "bash";
const STARTS_A_JOB: [&str; 2] = ["run", "start"];

pub fn is_a_job_line(ran: &Ran) -> bool {
    ran.args
        .windows(2)
        .any(|pair| pair[0] == "job" && STARTS_A_JOB.contains(&pair[1].as_str()))
}

pub fn behind_the_job_line(line: &str, command: &str, heavy: &[&Ran], shell: &str) -> String {
    let command = command.trim();
    if let [only] = heavy
        && is_one_plain_command(command, only)
    {
        return format!("{line} {command}");
    }
    let mut pieces = split_where_it_goes_to_the_background(command);
    let goes_to_the_background = pieces.pop_if(|last| last.trim().is_empty()).is_some();
    let (last, before) = pieces.split_last().unwrap_or((&command, &[]));
    let leaves_a_heavy_one_running = before.iter().any(|piece| ends_with_one_of(piece, heavy));
    let mut script = [before, &[*last]].concat().join("&");
    if leaves_a_heavy_one_running {
        script.push_str("\nwait");
    }
    let shell = if SHELLS_OF_A_SESSION.contains(&program_named(shell).as_str()) {
        shell
    } else {
        USUAL_SHELL
    };
    let words = [shell, "-c", script.trim()].map(String::from);
    let then = if goes_to_the_background { " &" } else { "" };
    format!("{line} {}{then}", lane::shell_join(&words))
}

fn is_one_plain_command(command: &str, only: &Ran) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    let is_plain =
        |letter: char| letter.is_ascii_alphanumeric() || READ_AS_WRITTEN.contains(letter);
    command.chars().all(is_plain)
        && words.split_first().is_some_and(|(program, args)| {
            program_named(program) == only.program && args == only.args
        })
}

fn ends_with_one_of(piece: &str, heavy: &[&Ran]) -> bool {
    pipelines(piece).last().is_some_and(|last| {
        everything_ran(std::slice::from_ref(last), Variables::new())
            .iter()
            .any(|ran| {
                heavy
                    .iter()
                    .any(|heavy| heavy.program == ran.program && heavy.args == ran.args)
            })
    })
}

fn split_where_it_goes_to_the_background(command: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut from = 0;
    let mut quote = None;
    let mut before = ' ';
    let mut letters = command.char_indices().peekable();
    while let Some((at, letter)) = letters.next() {
        match (quote, letter) {
            (None | Some('"'), '\\') => {
                letters.next();
            }
            (Some(open), _) if open == letter => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(letter),
            (None, '&') => {
                let next = letters.peek().map(|(_, next)| *next);
                let stands_alone =
                    !matches!(before, '&' | '>' | '<' | '|') && !matches!(next, Some('&' | '>'));
                if stands_alone {
                    pieces.push(&command[from..at]);
                    from = at + 1;
                }
            }
            (None, _) => {}
        }
        before = letter;
    }
    pieces.push(&command[from..]);
    pieces
}
