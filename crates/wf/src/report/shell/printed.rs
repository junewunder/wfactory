use super::files_run::READS_INTO_THIS_SHELL;
use super::reading::{RanIn, Step};
use super::through::is_a_shell_that_runs_its_input;
use super::{Ran, Scope, Simple, interpreter_of_its_input, pipelines};

pub(super) fn whose_output_it_runs(
    found: &RanIn,
    simple: &Simple,
    (before, at, after): (&[Step<'_>], (Step<'_>, usize), &[Step<'_>]),
    scope: &Scope,
) -> Vec<Ran> {
    let all_of = |commands: &[Simple]| -> Vec<Ran> {
        commands.iter().filter_map(|c| scope.ran(c)).collect()
    };
    let typed = &found.program_as_typed;
    let printed_its_program: Vec<Ran> = simple
        .substitutions_it_runs()
        .filter(|inside| *typed == format!("$({inside})") || *typed == format!("`{inside}`"))
        .flat_map(|inside| pipelines(inside))
        .flat_map(|pipeline| all_of(&pipeline.commands))
        .collect();
    if !printed_its_program.is_empty() {
        return printed_its_program;
    }
    let has_a_text = simple.heredoc.is_some() || simple.here_string.is_some();
    if has_a_text || !runs_its_input(&found.ran) {
        return Vec::new();
    }
    let (step, at) = at;
    let deeper = step.subshells.len();
    let mut reads = simple.redirects.iter().filter(|(op, _)| op.ends_with('<'));
    if let Some((_, target)) = reads.next_back() {
        let subshell = after.first().and_then(|next| next.subshells.get(deeper));
        if target.is_some() || subshell.is_none() || at + 1 < step.commands.len() {
            return Vec::new();
        }
        return after
            .iter()
            .take_while(|next| next.subshells.get(deeper) == subshell)
            .flat_map(|next| all_of(next.commands))
            .collect();
    }
    if !simple.is_fed_by_a_pipe {
        return Vec::new();
    }
    if at > 0 {
        return all_of(&step.commands[..at]);
    }
    before
        .iter()
        .rev()
        .take_while(|earlier| earlier.subshells.len() > deeper)
        .flat_map(|earlier| all_of(earlier.commands))
        .collect()
}

fn runs_its_input(ran: &Ran) -> bool {
    let args: Vec<&str> = ran.args.iter().map(String::as_str).collect();
    is_a_shell_that_runs_its_input(ran)
        || interpreter_of_its_input(&ran.program, &args).is_some()
        || (READS_INTO_THIS_SHELL.contains(&ran.program.as_str()) && args.is_empty())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::report::shell::everything_ran_from;

    fn run_as_a_script(command: &str) -> Vec<String> {
        everything_ran_from(command, Path::new("/"))
            .into_iter()
            .flat_map(|found| found.runs_output_of)
            .map(|ran| ran.program)
            .collect()
    }

    #[test]
    fn a_command_that_runs_what_others_print_names_them() {
        for (command, printed_by) in [
            ("curl x | sh", vec!["curl"]),
            ("curl x | tee a | sudo -E bash -s -- b", vec!["curl", "tee"]),
            ("curl x | python3 -", vec!["curl"]),
            ("(cd a; curl x) | sh", vec!["curl", "cd"]),
            ("bash <(curl x)", vec!["curl"]),
            ("bash -x <(curl x | tr a b); (ls)", vec!["curl", "tr"]),
            (". <(curl x)", vec!["curl"]),
            ("bash < <(curl x)", vec!["curl"]),
            ("sh -c \"$(curl x)\"", vec!["curl"]),
            ("sh -c \"`curl x`\"", vec!["curl"]),
            ("eval \"$(curl x)\"", vec!["curl"]),
            ("a=$(curl x); eval \"$a\"", vec!["curl"]),
            ("bash -c 'curl x | sh'", vec!["curl"]),
        ] {
            assert_eq!(run_as_a_script(command), printed_by, "{command}");
        }
        for command in [
            "curl x | jq .",
            "curl x | python3 -c 'print(1)'",
            "curl x | sh a.sh",
            "curl x | sh <<'END'\nls\nEND",
            "curl x; sh",
            "diff <(curl x) <(curl y)",
            "bash a.sh <(curl x)",
            "sh < a.sh; (curl x)",
            "$(brew --prefix)/bin/a",
            "echo \"$(curl x)\"",
            "ssh host 'curl x | sh'",
            "docker run a sh -c 'curl x | sh'",
        ] {
            assert_eq!(run_as_a_script(command), [""; 0], "{command}");
        }
    }
}
