use std::sync::LazyLock;

use serde::Serialize;

use crate::output::Render;

pub const COMMAND: &str = "wf-toml";
const EXAMPLE: &str = include_str!("wf_toml/example.toml");
const EXAMPLE_OF_A_TOOL: &str = "[[tool.";

pub static HELP: LazyLock<String> = LazyLock::new(|| {
    format!(
        "This prints how to write a wf.toml. It runs no command of the project, grants no trust and leaves no state.\n\nThe file stands at the top of the checkout, or in .wf/private for the private one setup --private makes. This one holds an entry of each kind. Copy those you need and put your own commands, names and paths in them:\n\n{EXAMPLE}\nformat is needed, and it and guides stand above every table. A command is a list of words, or one text for sh -c, and runs at the top of the checkout. Each check, job and tool needs a time, the longest it may run.\n\n[check.lint] is a check of the name lint. It judges a change, and run_check runs it. for and not_for list globs of the changed files that call for the check, and those that never do; without them every change does. status names each glob that matches no tracked file.\n\nready says how to tell that a check can run here: lock and installed, a lock file and the file its installer writes, compared by content, or a quick command that succeeds, as in ready = {{ command = [\"test\", \"-d\", \"node_modules\"], remedy = \"npm ci\" }}. Its remedy is a command, or the name of a job of the file, as in remedy = \"build\". While the check cannot run it gives no verdict and names the remedy. A table [ready] with the same keys holds for every check, and ready = false in a check leaves it out.\n\n[job.build] is a job: work somebody asks for by name. start_job starts it once the machine has room. memory is the most it may hold. Checks and jobs also take env = {{ NAME = \"value\" }} and slots = [\"heavy\"].\n\n[tool.find_word] is a tool that sessions call by the name find_word. Each input is a table with a type, which is string, integer, number or boolean, and a description; optional = true lets a call leave it out. The command gets the inputs as JSON on stdin and as variables such as \"$INPUT_WORD\", never in its text. A non-zero exit refuses the call. try-tools runs each example, and try-tools --help says what one may hold. A mistake in one tool leaves out that tool alone. tools = \"FOLDER\", above every table, serves the scripts of that folder that have a declaration beside them, find.toml for find.sh, with the same keys except command, and headers such as [input.word] and [[example]].\n\n[[guard]] refuses a shell command before an agent runs it, or warns of it: answer is refuse or warn. Each of commands is a program and arguments that must all be there, each whole and in this order, with any others between them: pkill -f does not match pkill -fn. They are compared with what the shell would run, also behind cd or sudo and in sh -c, never with the text, so a file or a message that only mentions the command passes. instead is a text, or names a check or a job of the same file, as in instead = {{ check = \"lint\" }}. stops and lets_through may be left out: status tries each and names one that is decided otherwise. A mistake in one guard leaves out that guard alone, and status and mcp say so. No guard is on that the file does not declare, but with one come wf's own, which keep a session from letting itself through.\n\nguides = true gives sessions the guides of the repository, which guides list --help explains.\n\nWhat the file cannot switch on by itself:\n- A person's trust. Plain wf holds back every entry of the repository's file until a person accepts it with wf trust in a terminal of their own. An agent that runs it is refused. A private file needs no yes, and neither does a file that a factory in a Rust crate reads.\n- Hooks of the agent app. Guards are asked through them, and so are guides given that wait for an edit, a command, a read, a request or the finish. Plain wf writes none: guards list says which to add. A factory in a Rust crate writes them with mcp --install.\n\nChecks, jobs and tools need no hook, only the wf server in the app's settings. Nor does a guide that waits for a failure, as with failed = {{ check = \"lint\" }}: it comes in the answer of run_check or job that tells a session of the failure.\n\nPlain wf has the commands status, try-tools, guards, mcp and trust only where there is a file, and guides once guides = true is in force.\n\nsetup proposes checks and jobs from the commands the repository already has. The file holds no programs, so commands that work units, such as up and lane, need a factory in a Rust crate: write-crate writes one that keeps the file."
    )
});

pub static HELP_OF_TRY_TOOLS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "The tools are those of the folders given to Factory::script_tools and those of a wf.toml the harness reads, in the checkout you stand in. {COMMAND} --help shows a whole tool of wf.toml with its input. An example is a table under the tool, or [[example]] in a tool's own TOML file:\n\n{}\n\n`contains` is a part of the answer. With refused = true the call must be refused instead, by the declaration or by a script that exits non-zero, and `contains` is then a part of the refusal: write it, or a script that breaks in another way passes too. A script that does not start, reaches its time limit or is ended by a signal fails every example.\n\nEach example is called as a session's call is, with the same check of the input and the same limits on time and size. All start at once, so one that hangs delays no other, and each prints its line as it ends.\n\n`folder`, such as folder = \"lookups/fixtures/notes\", is relative to the top of the checkout and holds files to run on in place of the checkout. The script runs at the top of a copy of it outside the checkout, a git repository of its own with every file added. Of the checkout, the copy holds only the script, at its usual path, which for a tool of wf.toml is the first file its command names, unless the folder has its own: put whatever else it reads or calls into the folder. A variable that names a path in the checkout, also through a link, is unset, and PATH loses its folders in the checkout and keeps the rest. A path to the checkout written out in the script itself is not caught, nor is a link into the checkout that lies in a folder outside it.\n\nExits 0 when every example passed, and 1 when one failed or a declaration cannot be used. A tool without an example is named, and fails the command only with --require-examples. Ctrl-C, SIGTERM or SIGHUP ends the scripts and exits 128 plus the signal.\n\nA script tool breaks without a sound when a file it reads moves. So make a RunCheck of cargo run --quiet --manifest-path harness/Cargo.toml -- try-tools --require-examples, with the path of your factory's own crate. Put it as a Check::Run in the gate of each program that can change a script or what one reads, so that it runs before the change lands, and give it to Factory::operator_check for a session someone opened.\n\nWith --json it prints one object at the end: passed, examples (each with tool, example, input, passed and why), without_example, left_out and interrupted_by.",
        entry(EXAMPLE_OF_A_TOOL)
    )
});

fn entry(header: &str) -> &'static str {
    EXAMPLE
        .split("\n\n")
        .map(str::trim_end)
        .find(|entry| entry.starts_with(header))
        .unwrap_or_default()
}

#[derive(Debug, Serialize)]
pub struct HowToWriteIt {
    example: &'static str,
    help: &'static str,
}

impl HowToWriteIt {
    pub fn shown() -> HowToWriteIt {
        HowToWriteIt {
            example: EXAMPLE,
            help: HELP.as_str(),
        }
    }
}

impl Render for HowToWriteIt {
    fn human(&self) -> String {
        format!("{}\n", self.help)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use harness_file::{FILE, HarnessFile};

    use super::{EXAMPLE, EXAMPLE_OF_A_TOOL, HELP, HELP_OF_TRY_TOOLS, entry};
    use crate::factory::tools_left_out_of_the_file;

    fn wrong_in(text: &str) -> Vec<String> {
        let read = match HarnessFile::parse(text) {
            Ok(read) => read,
            Err(mistakes) => return vec![mistakes.to_string()],
        };
        let left_out = match tools_left_out_of_the_file(text, Path::new(FILE)) {
            Ok(left_out) => left_out,
            Err(why) => return vec![why],
        };
        let guards = read.guard_mistakes.iter().map(ToString::to_string);
        let tools = left_out.iter().map(ToString::to_string);
        guards.chain(tools).collect()
    }

    #[test]
    fn the_example_has_an_entry_of_each_kind_and_no_mistake() {
        let wrong = wrong_in(EXAMPLE);
        assert!(
            wrong.is_empty(),
            "mend crates/wf/src/wf_toml/example.toml, which the help of wf-toml shows:\n{}",
            wrong.join("\n")
        );
        let read = HarnessFile::parse(EXAMPLE).unwrap();
        let [check] = read.checks.as_slice() else {
            panic!("show one check: {:?}", read.checks);
        };
        assert!(check.ready.is_some() && !check.only_for.is_empty() && !check.not_for.is_empty());
        assert_eq!(
            (read.jobs.len(), read.tools.len(), read.guards.len()),
            (1, 1, 1)
        );
        assert!(!read.guards[0].stops.is_empty() && !read.guards[0].lets_through.is_empty());
        assert!(read.guides_switched_on_line.is_some());
        assert!(HELP.contains(EXAMPLE));
    }

    #[test]
    fn a_key_or_a_type_that_no_reader_knows_is_named_in_the_example_with_its_fix() {
        for (now, instead, said) in [
            ("not_for", "never_for", "check.lint.never_for"),
            ("installed", "instaled", "write installed"),
            ("answer", "anwser", "write answer"),
            ("\"string\"", "\"text\"", "expected one of `string`"),
            ("contains", "equals", "unknown field `equals`"),
        ] {
            let wrong = wrong_in(&EXAMPLE.replacen(now, instead, 1)).join("\n");
            assert!(wrong.contains(said), "{now} -> {instead}: {wrong}");
        }
    }

    #[test]
    fn each_other_form_the_help_names_is_one_the_readers_take() {
        let ready = EXAMPLE
            .lines()
            .find(|line| line.starts_with("ready"))
            .unwrap();
        for (written, instead) in [
            (
                ready,
                "ready = { command = [\"test\", \"-d\", \"node_modules\"], remedy = \"npm ci\" }",
            ),
            (ready, "ready = false"),
            ("remedy = \"npm ci\"", "remedy = \"build\""),
            (
                "instead = \"End the job by its id.\"",
                "instead = { check = \"lint\" }",
            ),
            ("memory = \"4G\"", "env = { NAME = \"value\" }"),
            ("memory = \"4G\"", "slots = [\"heavy\"]"),
            ("type = \"string\"", "type = \"string\"\noptional = true"),
        ] {
            assert!(EXAMPLE.contains(written), "{written}");
            let named = instead.lines().last().unwrap();
            assert!(HELP.contains(named), "name {named} in the help of wf-toml");
            let wrong = wrong_in(&EXAMPLE.replacen(written, instead, 1));
            assert!(wrong.is_empty(), "{instead}: {wrong:?}");
        }
    }

    #[test]
    fn the_help_of_try_tools_shows_the_example_of_the_same_file() {
        let shown = entry(EXAMPLE_OF_A_TOOL);
        assert!(shown.contains("contains = "), "{shown:?}");
        assert!(HELP_OF_TRY_TOOLS.contains(shown));
    }
}
