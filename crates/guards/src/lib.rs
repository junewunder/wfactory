#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod default_branch;
pub mod earlier_edits;
pub mod forced_push;
pub mod generated;
mod git;
mod git_words;
pub mod heavy;
mod in_time;
pub mod kept;
pub mod killing;
pub mod lost_tests;
pub mod machine_install;
pub mod no_verify;
pub mod no_way_back;
pub mod packs;
mod patterns;
pub mod persons_settings;
pub mod private_words;
pub mod pushed_commits;
pub mod removal;
pub mod sent_out;
pub mod sent_secret;
pub mod shared_stash;
pub mod switch_off;
pub mod switched_checkout;
mod tool_words;
pub mod tried;
pub mod uncommitted;
pub mod waiting;

use wf::guard::Guard;

pub fn all() -> Vec<Guard> {
    vec![
        no_verify::guard(),
        uncommitted::guard(),
        earlier_edits::untouched(),
        earlier_edits::mixed(),
        killing::guard(),
        heavy::guard::<heavy::NoneListed>(),
        shared_stash::guard(),
        forced_push::guard(),
        pushed_commits::guard(),
        waiting::guard(),
        switch_off::guard(),
        removal::guard(),
        switched_checkout::guard(),
        sent_secret::guard(),
        private_words::guard(),
        generated::guard(),
        lost_tests::guard(),
        no_way_back::guard(),
        persons_settings::guard(),
        machine_install::guard(),
    ]
}

#[cfg(test)]
mod tests {
    use wf::guard::Example;

    #[test]
    fn every_guard_here_is_whole_and_right_about_its_own_examples() {
        let mut guards = super::all();
        guards.push(super::switch_off::harness_source(&["harness/src/", "a.rs"]));
        guards.push(super::default_branch::guard());
        assert_eq!(wf::guard::faults(&guards), [""; 0]);
    }

    #[test]
    fn every_guard_here_says_of_a_script_what_its_examples_say_of_the_command_in_it() {
        let mut differs = Vec::new();
        for guard in super::all() {
            let stopped = guard.examples.stopped.iter().map(|example| (example, true));
            let let_through = guard.examples.let_through.iter();
            let let_through = let_through.map(|example| (example, false));
            for (example, is_stopped) in stopped.chain(let_through) {
                let Example::Runs(command) = example else {
                    continue;
                };
                let in_a_script = format!("cat > a.sh <<'END'\n{command}\nEND\nbash a.sh");
                let says = guard.matches_example(&Example::runs(&in_a_script));
                if says.ok() != Some(is_stopped) {
                    differs.push(format!("{}: {command}", guard.name));
                }
            }
        }
        assert_eq!(differs, [""; 0]);
    }
}
