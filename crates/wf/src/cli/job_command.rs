use std::path::PathBuf;

use clap::{Args, Subcommand};
use jiff::SignedDuration;
use machines::job;

use super::parsers::{
    parse_duration, parse_env, parse_job_state, parse_passed, parse_reason, parse_room_poll,
    parse_size, parse_slot,
};
use crate::unit_name::UnitName;

#[derive(Debug, Args)]
pub struct SlotHoldArgs {
    #[arg(value_name = "SLOT", value_parser = parse_slot, help = "The slot to hold, such as phone")]
    pub slot: String,
    #[arg(long, visible_alias = "note", value_parser = parse_reason, help = "What it is held for, in one line, which whoever waits for the slot reads")]
    pub why: String,
    #[arg(
        long,
        value_name = "PID",
        help = "The process that holds the slot, which ends the hold when it ends; the agent app that runs this shell when left out"
    )]
    pub process: Option<u32>,
    #[arg(long = "for", value_name = "DURATION", default_value = crate::job::DEFAULT_HOLD, value_parser = parse_duration, help = "The longest the hold lasts, such as 30m or 3h")]
    pub at_most: SignedDuration,
    #[arg(long, value_name = "DURATION", value_parser = parse_duration, help = "Wait this long in line for the slot, such as 30m, in place of being refused while it is full")]
    pub wait: Option<SignedDuration>,
    #[arg(long, default_value = "15s", requires = "wait", value_parser = parse_room_poll, help = "With --wait, the longest to sleep between asks, from 100ms to 1m")]
    pub poll: SignedDuration,
}

#[derive(Debug, Subcommand)]
pub enum JobCommand {
    #[command(
        about = "Start a command as a detached job and print its id and name",
        after_help = format!("Its stdout and stderr go to jobs/<id>.out in the state directory. From this shell the job gets {passed}, each if it is set and --env does not set it. It gets {unit} the same way, so a job started inside a unit is still known to be in it. No other variable of this shell is passed unless --pass names it, and the job also sees the systemd user manager's own environment, or, where jobs run under the job supervisor, only {from_the_caller} of this shell. On a Mac, those of ~/.cargo/bin, /opt/homebrew/bin and /usr/local/bin that exist and are not in its PATH are added at the end of it, and job show lists them. The job supervisor also lets a job open {open_files} files, or as many as the hard limit allows, where this shell allows fewer.\n\nBefore you start a command again, job earlier -- COMMAND shows how long its earlier runs took, the memory they reached and what a start would count it at.\n\nRefused for room it exits 1 with the numbers and starts nothing. With --wait it waits in wf: job room lists it from its first refusal, and the log holds when the wait began, a beat every ten minutes, and how it ended with how long it took (job.waits_for_room, job.found_room, job.left_without_room). Ctrl-C, SIGTERM or SIGHUP while it waits ends the wait with nothing started and exits 128 plus the signal, unless the signal was ignored when wf started, as SIGHUP is under nohup. A signal that arrives once the job is admitted is too late: the job starts and is printed.\n\nA job run again and again whose result depends only on its inputs is worth keeping in the cache instead: see cache --help.", passed = crate::job::PASSED_THROUGH.join(", "), unit = lane::WF_UNIT, from_the_caller = os::FROM_THE_CALLER.join(", "), open_files = os::OPEN_FILES)
    )]
    Start {
        #[arg(
            long,
            help = "Working directory of the job, where a program named by a relative path such as scripts/check.sh is found; defaults to the current directory"
        )]
        dir: Option<PathBuf>,
        #[arg(long = "env", value_name = "K=V", value_parser = parse_env, help = "Set a variable for the job; repeat for more")]
        env: Vec<(String, String)>,
        #[arg(long = "pass", value_name = "NAME", value_parser = parse_passed, help = "Hand on this variable of this shell, such as TOKEN; repeat for more. Its value is on no command line and in no log, only its name. One that is not set refuses the start by name, and an empty one counts as set")]
        pass: Vec<String>,
        #[arg(long, value_parser = parse_size, help = "Kill the job past this much memory, such as 512M or 2G; no swap. On a machine without systemd, such as a Mac, wf adds up the memory of the job's processes once a second and ends the job when that is past the cap, so the job can pass it for a moment")]
        memory_max: Option<u64>,
        #[arg(long, value_parser = parse_size, help = "The memory the job will hold at its most, such as 2G, without the files the system keeps in memory for it: a peak you measured (job earlier -- COMMAND finds those of its earlier runs), or a guess you say is one, never the cap or another command's number. A first run starts only if that much is free after the reserve, what running jobs hold back and the one margin; once earlier runs of the same command recorded a peak, it is counted at the highest of the last five instead, and a running job at what it has shown after its first two minutes, above or below this. On a Mac, a memory pressure warning or critical level also blocks a start with this option, even when enough memory appears available")]
        memory_needed: Option<u64>,
        #[arg(long = "slot", value_name = "SLOT", value_parser = parse_slot, help = "Start the job only while this slot has room on this machine, counted over every factory's jobs, such as heavy; repeat for more")]
        slots: Vec<String>,
        #[arg(
            long,
            value_name = "ID",
            help = "Start the job inside this hold of yours, the id job hold printed: it takes the hold's slots without waiting for them, whether or not --slot names them"
        )]
        inside: Option<i64>,
        #[arg(long, default_value = "10s", value_parser = parse_duration, help = "How long a stopped job has to exit before it is killed")]
        stop_timeout: SignedDuration,
        #[arg(
            long,
            help = "On a Mac, keep the machine awake while the job runs, on battery too as long as the lid is open. It cannot keep a laptop awake whose lid is shut on battery. Checks and the jobs a session starts have a time limit and do so without being asked. Elsewhere, or where caffeinate fails, the job runs all the same and the log says why the machine may sleep (awake.not_held). A caffeinate that fails later in the job is logged when wf next looks at the job, as job wait does"
        )]
        stay_awake: bool,
        #[arg(long, value_name = "DURATION", value_parser = parse_duration, help = "Wait this long for room, such as 30m or 8h, when the job is refused for disk space, memory or a slot, in place of exiting: wf says why once on stderr and again when what it waits for changes, asks again every --poll, and at least every 15 seconds while it is in line for a slot or every 5 when it is next, and starts the job as soon as it is admitted. Past it the job is refused as it is without --wait")]
        wait: Option<SignedDuration>,
        #[arg(long, default_value = "15s", requires = "wait", value_parser = parse_room_poll, help = "With --wait, the longest to sleep between asks, from 100ms to 1m")]
        poll: SignedDuration,
        #[arg(
            last = true,
            required = true,
            value_name = "COMMAND",
            help = "The command and its arguments, after --"
        )]
        command: Vec<String>,
    },
    #[command(
        about = "Hold a slot over several commands, such as a phone or a board that serves one session at a time",
        after_help = "The hold is a small job that takes the slot, so a job of any factory on this machine that names the slot waits until the hold ends, and job room shows who holds it, since when and why. It ends on job release, within seconds of its holder's end, or after --for. The holder is the agent app that runs this shell, or the process that --process names.\n\nStart the holder's own jobs with job start --inside ID, where ID is what this command prints: they do not wait for the slot. One that still runs when the hold ends keeps the slot until it ends.\n\nOnly a slot with a limit can be held: machine set slots.phone 1 gives the slot phone one place for every factory on this machine, and .slot(\"phone\", 1) in the factory gives it one for that factory's jobs. While the slot is full the hold is refused with who has it, or waits in line with --wait. A command that uses the phone or board without naming the slot is not stopped."
    )]
    Hold(SlotHoldArgs),
    #[command(
        about = "End a hold that job hold began, and wait until it has ended",
        after_help = "Jobs started inside it run on, and keep the slot until they end. It exits 0 for a hold that was over already too, and says how that one ended."
    )]
    Release {
        #[arg(help = "The hold's id; this session's only hold when left out")]
        id: Option<i64>,
    },
    #[command(
        about = "Run a command as a job, wait for it, and exit with the command's own exit code",
        after_help = format!("For any heavy command, such as a build or a test run, in place of running it in the shell. It waits up to {patience:#} for room on the machine, prints the job's id and output file as soon as it starts, and prints how it ended and the end of its output when it ends. Nothing needs piping into tail.\n\nThe need for memory is not yours to name: it is the highest peak of the last {runs} runs of the same command, and for a first run {first}, or a quarter of the machine's memory if that is less.\n\nThe job outlives this command. When the shell cuts it off, run the same command in the same directory again: while the job runs, that joins it and starts nothing.\n\nExits with the command's own code. A command that gave none exits above 125: 128 plus the signal that ended it, {oom} when it was killed because memory ran out, {stopped} when it was stopped, 127 when its program was not found, and {not_run} when its program was found but could not be executed, or wf could not run it or follow it to its end. A command that exits {not_executed} and prints nothing is taken for one that could not be executed, as systemd reports that the same way. A signal to this command exits 128 plus that signal and leaves the job running. The last lines say which it was. With --json it prints one line when the job starts and one when it ends.\n\nThe job runs in the current directory with the variables job start --help names. Set another one in the command: job run -- env NAME=VALUE COMMAND.", patience = crate::job_run::PATIENCE, runs = jobs::EARLIER_RUNS, first = jobs::bytes_in_words(crate::job_run::FIRST_RUN_NEED), oom = crate::job_run::OUT_OF_MEMORY_EXIT, stopped = crate::job_run::STOPPED_EXIT, not_run = crate::job_run::NOT_RUN_EXIT, not_executed = os::NOT_EXECUTED_EXIT)
    )]
    Run {
        #[arg(
            last = true,
            required = true,
            value_name = "COMMAND",
            help = "The command and its arguments, after --"
        )]
        command: Vec<String>,
    },
    #[command(
        about = format!("List the jobs that have not ended, then the {} that ended last, one line each", crate::job::LATEST_ENDED),
        after_help = format!("Each line holds the start of the job's command: job show ID prints the whole of it. Beside a job that has not ended, LAST GOOD RUNS says how many of the last {} runs of the same command that exited 0 are known and the shortest and longest time they took. With --json it prints every job, oldest first and whole, with or without --all, and one that has not ended has the same under running.", jobs::EARLIER_RUNS)
    )]
    List {
        #[arg(long, value_parser = parse_job_state, help = "Only jobs in this state, such as running or lost")]
        state: Option<job::State>,
        #[arg(long, help = "Every job that has ended, not only the latest")]
        all: bool,
    },
    #[command(
        about = "Show one job: its command, times, ending, output file and transitions, and while it runs how long its command's last good runs took"
    )]
    Show {
        #[arg(help = "The job's id")]
        id: i64,
    },
    #[command(
        about = "Show a command's earlier runs: when, how long, how each ended, the memory it reached and declared, and the peak the next start would count it at",
        after_help = format!("Given the whole command, exactly as job start takes it, it shows the latest {runs} runs, newest first, any older one the count is taken from, and the peak job start --memory-needed counts it at, whatever need it names. Given only the first words, it lists the commands that begin with them, the latest run first, each with its last job, how many runs it had, the highest peak of any of them and its longest good run: one that exited 0. Words are whole arguments, so cargo test finds cargo test -p toy and cargo te does not. When a command is itself the beginning of others, both are shown.\n\nPEAK leaves out the files the system keeps in memory for a job, and is known only for a run read closely enough: name a need from it. WITH FILES is all of it: name a cap from it. A peak that says at least is that of a run killed because memory ran out, at its cap if it had one: its real need is higher. RAN FOR and the longest good run leave out time spent waiting for a build folder.\n\nIt starts nothing and asks the OS nothing. It exits 0 for a command that never ran too, and says so. At most {commands} commands are listed. With --json it prints every one, whole, with peaks in bytes.", runs = crate::job::RUNS_SHOWN, commands = crate::job::COMMANDS_SHOWN)
    )]
    Earlier {
        #[arg(
            last = true,
            required = true,
            value_name = "COMMAND",
            help = "The command and its arguments, or only its first words, after --"
        )]
        command: Vec<String>,
    },
    #[command(about = "Ask a job to stop; follow it with observe or wait")]
    Stop {
        #[arg(help = "The job's id")]
        id: i64,
        #[arg(long, alias = "why", default_value = "", help = "Why it is stopped")]
        note: String,
    },
    #[command(
        about = "Ask the OS about one job, or every job not yet ended, and record what it says"
    )]
    Observe {
        #[arg(help = "The job's id; all live jobs when left out")]
        id: Option<i64>,
    },
    #[command(
        about = "Observe jobs until the first of them ends, and print its ending",
        after_help = "Exits 0 when the job exited with code 0, 1 when it ended any other way, and 2 when --timeout passed first. The jobs that have not ended keep running.\n\nWith several ids it ends with the first job to end, whatever the order of the ids, and that job sets the exit code. It prints how that job ended, where its output is and how the output ends, then which jobs still run. A job that had ended by the same look is printed the same way after it. Run in the background by a session, it wakes the session when a job ends.\n\nWith --then-take it also says, last, how that unit stands once the wait is over and what to do about it: take it, leave it because a lane or another session went on with it, or wait again because its job still runs. The unit is read then, not when the command starts, and nothing about it is changed. With --json that is the field unit, whose next is take, held_here, wait_again or leave."
    )]
    Wait {
        #[arg(
            required = true,
            value_name = "ID",
            help = "The job's id; give several to end with the first of them that ends"
        )]
        ids: Vec<i64>,
        #[arg(long, value_parser = parse_duration, help = "Give up after this long, such as 90s or 30m; waits for good when left out")]
        timeout: Option<SignedDuration>,
        #[arg(long, value_name = crate::unit_name::VALUE_NAME, help = format!("Say too what to do about this unit, which waits for the job, as it stands when the wait is over; name it by {}", crate::unit_name::SPELLINGS))]
        then_take: Option<UnitName>,
        #[arg(long, default_value = "500ms", value_parser = parse_duration, help = "How long to sleep between observations")]
        poll: SignedDuration,
    },
    #[command(
        about = "Forget every job the OS still has under this state's prefix that no live job accounts for"
    )]
    Sweep,
    #[command(
        about = "Show why a job waits: free disk space at the state directory, available memory, memory pressure on a Mac, the reserve, what each running job on this machine declared, holds, uses with the files the system keeps in memory for it, has peaked at, is counted on and holds back, and why, whichever factory started it, the one margin, the memory held for a merge check that waits for it, what is left to admit into, the cores and their load, this store's dev servers with their checkouts and what each holds, its commands waiting for room with their place in line, and who holds each slot",
        after_help = "The reserve and the slots' capacities come from ~/.config/wf/machine.toml when it sets them (machine set changes them), such as memory_reserve = \"4G\" and a [slots] table with heavy = 2; a slot the file does not name has the number the factory gives it with Factory::slot, and one with neither admits every job. The same file's merge_check_cpu_weight sets how much of a contended processor the check of a lander or stack lander gets, where every other job has 100: 400 unless set, up to 10000, and 0 turns it off. job show names the weight a job was launched with. Its job_runner says what runs the jobs of every factory here: \"systemd\", or \"supervisor\", wf's own, for a machine without systemd. Unless set, it is systemd on Linux, and the supervisor on a Mac and for a Linux user who has no service manager, as in most containers: the program that asks a manager is not on the PATH, or finds nothing to connect to, and no socket of a manager is there. A manager that is slow or refuses is an error, and status names the runner and why it was picked. Set it while no job runs: one started under the other runner is named here and in job list, and is not counted, followed or stopped until the line is set back. Lanes, landers and up need systemd. A factory names the slots its own checks and jobs take: in the repo wf is built from, each full check of a lane, a session or a trial takes full-check, so full-check = 1 runs them one at a time, while the stack lander's gate takes no slot and never waits behind them. Commands that wait for a slot with a capacity get it in the order they first asked, across every factory on the machine, however seldom each asks again; the check of a lander or stack lander goes before every other. A place in line ends when its process is gone or it has not asked for 90 seconds; one that asks after that keeps the order of its first ask. A command that lacks memory, disk space or another slot keeps no free place from those behind it. While the check of a lander or stack lander lacks nothing but memory, no other job of any factory is admitted into the memory it needs: jobs that run go on, and what is free beyond that need is given out. A job that declares no memory is then admitted and counted as if it had declared the most its command's earlier runs used, and one whose command has no earlier run waits until none is held. That holds for sessions too; only the lanes and landers themselves, which run until they are stopped, start all the same. No memory is held for one that would not fit with every job but the lanes and landers ended, nor once its process is gone or it has not asked for 90 seconds. The room names each such check, its command and since when memory is held for it, and the log keeps how long (job.memory_hold, and job.found_room with merge_check). IN LINE shows the place of each waiting command, and for each slot how many commands of all factories wait for it. Under the slots, each hold on one (job hold) says who holds it, since when and why, and which jobs run inside it. A running job holds back its declared need until it has shown its size: while it cannot be read, for its first two minutes when its command has no earlier run, and for its whole run when an older wf started it. After that it is counted at its peak, or its command's earlier peak if higher, above or below what it declared, and holds back that less what it holds. HOLDS and PEAK leave out the files the system keeps in memory for a job and gives back when the room is needed; files in shared memory and in a /tmp kept in memory stay in. WITH FILES is all of it, which is what --memory-max limits. A peak without files is known only when a lane, job wait or job run read the job at least every 10s since its launch, and an earlier run's only when it was read so to its end; where an earlier run's or the reading itself is missing, the files are counted too and WHY says so. A running job read with a longer gap stays counted at no less than the most it was read to hold: PEAK then says at least, WHY says why, and with no closely read earlier run to go by, its files are counted too when that holds back as much. Of the jobs past their first two minutes that are counted at their own peak, only the two furthest below it hold that back, as jobs do not return to their peaks together. Beside them the room keeps one margin for any of them outgrowing what it has shown: half the most any has shown, at least 512M. A command wf is waiting to admit, for a lane, a session's tool or job start --wait, is listed from its first refusal until it starts or its caller leaves; two waits for one command are two rows. A refusal whose caller did not wait is listed apart for five minutes, by command, directory and tag, until that command starts. wf stops starting jobs when free space at the state directory falls below the smaller of 5% and 10 GiB. The cores and their load are shown, never counted. Every factory on a machine shares one admission lock and counts the others' jobs. A job of a factory this one runs within its state directory, as a trial's is, is shown with the name this one gives it. A factory started with WF_OTHER_FACTORIES set, as a trial's is, counts the others' jobs and shows no name of theirs. Only a test sets WF_ADMISSION_DIR, to its own folder: the lock is then in that folder, only jobs admitted there are counted, memory is read from a file named meminfo there if it holds one, with the limits of a folder named cgroup, a folder named runtime there stands for the user's runtime folder, and the first line here says so."
    )]
    Room,
}

impl JobCommand {
    pub fn name(&self) -> &'static str {
        match self {
            JobCommand::Start { .. } => "job start",
            JobCommand::Hold(_) => "job hold",
            JobCommand::Release { .. } => "job release",
            JobCommand::Run { .. } => "job run",
            JobCommand::List { .. } => "job list",
            JobCommand::Show { .. } => "job show",
            JobCommand::Earlier { .. } => "job earlier",
            JobCommand::Stop { .. } => "job stop",
            JobCommand::Observe { .. } => "job observe",
            JobCommand::Wait { .. } => "job wait",
            JobCommand::Sweep => "job sweep",
            JobCommand::Room => "job room",
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn job_start_takes_slots_by_name_and_refuses_a_bad_one() {
        use clap::Parser;

        use crate::cli::{Cli, Command, JobCommand};
        let started = Cli::try_parse_from([
            "wf", "job", "start", "--slot", "heavy", "--slot", "gpu", "--", "make",
        ])
        .unwrap();
        let Command::Job(JobCommand::Start { slots, .. }) = started.command else {
            panic!("{started:?}");
        };
        assert_eq!(slots, ["heavy", "gpu"]);
        assert!(
            Cli::try_parse_from(["wf", "job", "start", "--slot", "a,b", "--", "make"]).is_err()
        );
    }
}
