use clap::{Arg, ArgMatches, Command};
use jiff::SignedDuration;
use wf::Hand;

use crate::command::{InThisFactory, Subcommand};
use crate::friction::friction;
use crate::picked::{missing_transcripts, picked_calls, sessions_arg};

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
    Command::new("list")
        .about("Rank recurring calls and named detours, and list empty and failed gathers")
        .after_help("Most sessions first, then most units, then most calls. A session is one run of a lane's session or of a reviewer, or one session someone opened in this checkout or a worktree of it, also when a script ran it. LANES and OPENED give the same of each group, and --sessions picks one. A session someone opened is read whole from its Claude Code transcript, with the calls of its subagents, and counts once: when it took a unit, the log's copy of its calls is left out and the unit still counts under UNITS. When the transcript is gone, the log's copy counts, also as one session however many units it took. What such a session was offered is not known, so it is not judged for detour:offered-command-in-shell. Without --since every transcript is read, which can take a while. SESSIONS reads as sessions with the friction, of the sessions judged. A session is not judged when calls it ran are missing from the log, when a line of its transcript cannot be read, when it ran before the log had an event the count reads, when an input was cut at the limit and nothing in the session matched, or when the count needs what the session was offered and that is unknown. Each record and the whole list say how many were not judged and why. The list calls a session judged when every kind of friction could be judged in it. A call that repeats a shape within itself counts once, where report tools counts each time. A name is its kind and a hash of its title, or for a detour or gathered input its kind and title, so it stays the same from run to run.\n\nWhat every session does is left out: a command that only reads, searches or moves files, looks at git or at the machine's load, or sleeps, and an inline script that only changes files. friction show still gives one by its name. An inline script is listed by the work it does, such as a script that queries SQLite, once for each kind of work, and by its code when that names none.\n\ndetour:assignment-reread is listed from one call. It counts the calls that fetched the assignment again before the session first edited a file: read_inputs, a read of a file the assignment was gathered in, or github_read or gh issue view on the unit's own issue. Those files are the ones the factory names, or every gathered file when it names none, and then the first read of each is not counted. The first fetch of each assignment is not counted either, so a session that took two units may fetch each once, and a session that never edited is counted whole.\n\ndetour:jobs-directory-search is listed from two calls. It counts the Bash calls that list, search, glob in or change into the directory every job of this state directory writes its output to. Reading one named output file is not counted.\n\ndetour:offered-command-in-shell is listed from two calls. It counts the Bash calls in which a command begins with the words of a check or job the session was offered, whatever follows them, also when a hook then refused the call. A table after the list gives each offered name, from one call: of the judged sessions offered it, those that ran it in the shell, those that asked for it with run_check or start_job, and those that did both. A command that begins with several offered commands counts under the longest. A session whose offer the store does not hold is not judged for it.\n\ndetour:sleep-poll is listed from one call. It is a loop of a session that slept in the shell and then looked at a job or check: a Bash call that runs sleep, where that call or the next one is run_check, job, the factory's own job command, or a look at a file in the jobs directory. A call that also asks a server with curl or wget slept for the server, so it counts only when it looks at a job itself. CALLS is the number of loops, and friction show gives the loops of each session. Listed apart, and no detour, is how often job or run_check answered that one job was still running, counted by when it answered: several such calls can be one long wait.\n\ndetour:check-rerun-unchanged is a group of its own after the list. It counts runs of a check, not calls: several run_check calls that follow one job are one run. A run counts when an earlier run of the same check, with the same command and for the same unit, had ended on the same tree before it was launched. Reruns after a pass, after a failure and after a run that gave no verdict, such as one stopped by a restart, are apart, by the latest earlier run on that tree that gave a verdict. A pass during which the files changed is no earlier run, since the gate cannot take it. The time is from the job's launch to its end. A run with no recorded tree, such as a check that runs in a tree of its own, is not judged. With --since, a run counts when it ended in the period or is still running, whenever the earlier run was.\n\nempty-input:NAME counts gathers of NAME that returned only whitespace, JSON null, an empty JSON string, an empty object or an empty array. The total examined counts successful gathers. Failures count separately. The list names up to five affected units per input. Use friction show empty-input:NAME for all of them. With --since, a gather counts when it ended in the period.\n\nThe harness tools used by sessions the owner opened are a group of their own at the end, whatever --sessions picks: how many started, their calls and refusals by harness tool, and for each owner job the factory offers, the sessions that started it, of those that started, and the times it was started. One such session is one run of the tool server (wf mcp) outside a lane. It counts in the period when the last thing it asked for, or its start, is in it, and then counts whole. When it took a unit, the calls copied from its thread to the log count in the list above, under that unit with --sessions lanes and as part of the whole session otherwise. They include its harness tool calls, so never add the two totals.")
        .arg(
            Arg::new("since")
                .long("since")
                .value_parser(wf::parse_report_window)
                .help("Only sessions and gathers that ended, or owner sessions that last asked for something, this recently, such as 2h or 7d (each day is 24 hours)"),
        )
        .arg(sessions_arg())
}

fn run(asked: &ArgMatches, here: &InThisFactory, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let log = here.log(hand)?;
    let since = asked.get_one::<SignedDuration>("since").copied();
    let since_micros = wf::since_micros(hand.now(), since)?;
    let mut found = friction(&picked_calls(
        asked,
        &log,
        since_micros,
        &here.owner_jobs,
        hand,
    )?);
    found.no_transcripts_at = missing_transcripts(asked);
    hand.show(&found.human(), &serde_json::to_value(&found)?)
}
