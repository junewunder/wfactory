use std::num::NonZeroU32;
use std::path::PathBuf;

use clap::Subcommand;
use jiff::SignedDuration;
use tracker::{LAST_FINISHED, LEAST_FINISHED, LabelChange, OwnerAction, QuestionRef};

use super::parsers::{parse_duration, parse_json, parse_label};
use super::{ListArgs, OwnerAct, QuestionCommand};
use crate::commands::{NEEDS_SOMEBODY_EXIT, TIME_OVER_EXIT};
use crate::unit_name::{Needed, SPELLINGS, UnitName, VALUE_NAME};

const UNIT: &str = "The unit: its id, its key, OWNER/REPO#N or issue:N";

#[derive(Debug, Subcommand)]
pub enum TrackerCommand {
    #[command(
        about = "Queue a new unit at the back of the line, with --like an earlier one again, or with --file a whole plan of units that need one another",
        after_help = "With --like, the title, body, kind, payload, labels and priority come from the earlier unit, and each one given here replaces its own, except that --label adds to them. The new unit starts from the branch as it is now, with no attempts, needs, key or --from commit of the earlier one. Use it for work that repeats, or to bring back a dropped unit.\n\nA plan is JSON Lines: one JSON object a line, one line a unit, such as {\"name\":\"api\",\"title\":\"Write the API\"} and {\"title\":\"Call it\",\"needs\":[\"api\",4]}. Only title is required. The fields body, kind, needs, payload, key, labels (a list) and priority mean what the arguments here do, and start is --from. name is the entry's own within the file: needs takes such names, in any order, next to everything --needs takes. The whole plan is checked and written in one transaction, so no lane sees part of it, and one bad line refuses all of it. An entry whose key is on a unit that is still open adds nothing and stands for that unit, which keeps the needs it has. So the same file can be added again, but its entries without a key are then added twice. The answer gives each entry's unit id, and with --json ids maps each name to its id."
    )]
    Add {
        #[arg(
            required_unless_present_any = ["like", "file"],
            help = "A short title for the unit; with --like, the earlier unit's if left out"
        )]
        title: Option<String>,
        #[arg(
            long,
            value_name = "PLAN",
            conflicts_with_all = ["title", "like", "body", "kind", "needs", "from", "payload", "key", "labels", "priority", "pictures"],
            help = "Add every unit in this JSON Lines file and the needs between them, or none of them if a line is refused"
        )]
        file: Option<PathBuf>,
        #[arg(
            long,
            requires = "file",
            conflicts_with_all = ["title", "like"],
            help = "Check the plan and print it in the order it could be worked, and add nothing"
        )]
        dry_run: bool,
        #[arg(
            long,
            value_name = VALUE_NAME,
            help = "Make the unit like this earlier one, whatever its state, with only the differences given; a unit made from a GitHub issue is refused"
        )]
        like: Option<UnitName>,
        #[arg(long, help = "What the unit asks for, in full")]
        body: Option<String>,
        #[arg(
            long,
            help = "Which program works the unit, such as unit or review; a factory refuses a kind it has no program for. If neither this nor --like is given, it is unit, or the factory's only kind if it does not work unit; a factory with several kinds and no unit refuses and lists them"
        )]
        kind: Option<String>,
        #[arg(
            long = "needs",
            value_name = "UNIT|q:QUESTION|probe:NAME:ARG|after:TIME",
            help = "A unit (its id, its key, OWNER/REPO#N or issue:N) that must be done, a question (q:<name> or q:<id>) that must be answered or withdrawn, a probe the factory registers (probe:<name>:<argument>) that must say met, or a time (after:2026-12-10T02:00:00Z) that must pass, before this unit can be claimed; repeat for more"
        )]
        needs: Vec<Needed>,
        #[arg(
            long,
            value_name = "REV",
            help = "Start the unit's first work tree at this commit of the factory's checkout, such as a branch an older harness left, instead of the remote branch's tip"
        )]
        from: Option<String>,
        #[arg(
            long,
            value_name = "JSON",
            value_parser = parse_json,
            help = "Data the unit's program reads, as one JSON value such as '{\"function\":\"clamp\"}'; fixed once added"
        )]
        payload: Option<serde_json::Value>,
        #[arg(
            long,
            help = "What the unit is about in the project's words, such as mage/fireball: added only when no unit with this key is still open, otherwise that unit is shown"
        )]
        key: Option<String>,
        #[arg(
            long = "label",
            value_name = "LABEL",
            value_parser = parse_label,
            help = "A label for lanes to choose by with --only and --not; repeat for more"
        )]
        labels: Vec<String>,
        #[arg(
            long = "picture",
            value_name = "FILE",
            help = "A PNG, JPEG, GIF or WebP picture the unit's session should look at: copied into the state directory and linked at the end of the body under its file name, for a program that gathers the unit's pictures; repeat for more"
        )]
        pictures: Vec<PathBuf>,
        #[arg(
            long,
            allow_negative_numbers = true,
            help = "Claimed before every unit of lower priority, oldest first among equals; 0 if neither this nor --like is given"
        )]
        priority: Option<i64>,
    },
    #[command(
        about = "Add labels to a unit and remove them, such as +gpu -small",
        after_help = "Lanes started with --only or --not choose units by their labels. Removing a label the unit does not carry does nothing. To remove a label that reads as one of this command's own flags, such as -v or -h, put -- before the changes: tracker label 3 -- -v"
    )]
    Label {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(
            required = true,
            allow_hyphen_values = true,
            value_name = "+LABEL|-LABEL",
            help = "+name adds a label, -name removes one"
        )]
        changes: Vec<LabelChange>,
    },
    #[command(
        about = "Set a unit's priority on this machine: claiming takes the highest first, then the oldest, or the lowest number among the issues a GitHub issue lane lists",
        after_help = "Every unit starts at 0, and so does a listed GitHub issue with no unit yet. For such an issue the priority is kept under its number: lanes take the issue by it, and its unit gets it when a lane takes the issue. No unit is made. If the last listing does not hold the issue, for example because it lacks the label, the priority is kept all the same and the answer says so. Closing an issue ends the priority set before it, kept or on its unit, so an issue opened again starts at 0. --first goes one above everything that now waits in the queue, so the last issue put first is taken first. A negative priority waits behind the rest. A priority moves no unit past an unmet need, a hold or a claim on another machine. Each machine keeps its own store, so set the priority on every machine whose lanes should follow it."
    )]
    Prioritize {
        #[arg(
            value_name = VALUE_NAME,
            help = "The unit by its id or key, or the issue, which needs no unit yet, as OWNER/REPO#N or issue:N"
        )]
        id: UnitName,
        #[arg(
            allow_negative_numbers = true,
            required_unless_present = "first",
            help = "The new priority"
        )]
        priority: Option<i64>,
        #[arg(
            long,
            conflicts_with = "priority",
            help = "Put it above everything that now waits, in place of a priority"
        )]
        first: bool,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why it moves in the queue"
        )]
        note: String,
    },
    #[command(
        about = "Let lanes take one issue though the factory holds back issues like it, by its priority as any other; the rest stay held",
        after_help = "It passes a hold the factory lets an exemption pass, as its own help says, and no other: not an unmet need, a blocker on GitHub or a claim on another machine. The issue needs no unit yet. status shows who exempted it and why. An exemption lasts until the issue's unit is done or `tracker unexempt` takes it back, also when an attempt hands the unit back to the queue. Each machine keeps its own store, so exempt the issue on every machine whose lanes should take it."
    )]
    Exempt {
        #[arg(
            value_name = VALUE_NAME,
            help = "The unit by its id or key, or the issue, which needs no unit yet, as OWNER/REPO#N or issue:N"
        )]
        which: UnitName,
        #[arg(long, alias = "why", help = "Why it cannot wait for the hold to lift")]
        note: String,
    },
    #[command(about = "Take back an exemption, so that the factory holds the issue back again")]
    Unexempt {
        #[arg(
            value_name = VALUE_NAME,
            help = "The unit by its id or key, or the issue as OWNER/REPO#N or issue:N"
        )]
        which: UnitName,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why it can wait after all"
        )]
        note: String,
    },
    #[command(
        about = "Hold a unit back until another unit is done, a question is resolved, a probe says met or a time passes",
        after_help = "A queued unit is claimed only once every unit it needs is done, every question it needs is answered or withdrawn, every probe it needs has said met and every time it needs has passed. A need that would close a loop is refused, and so is a probe the factory registers under no such name. The factory's built-in scheduled function probes asks each probe an unmet need names, no more often than the probe's interval; a probe that met stays met, and one that could not tell shows its error in tracker show. A need on a dropped unit is never met: remove it with unneed."
    )]
    Need {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(
            value_name = "UNIT|q:QUESTION|probe:NAME:ARG|after:TIME",
            help = "The unit it needs done (its id, its key, OWNER/REPO#N or issue:N), q:<name> or q:<id> it needs resolved, probe:<name>:<argument> it needs met, or after:<time> it needs passed"
        )]
        on: Needed,
    },
    #[command(about = "Take back a need added with --needs or need")]
    Unneed {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(
            value_name = "UNIT|q:QUESTION|probe:NAME:ARG|after:TIME",
            help = "The unit (its id, its key, OWNER/REPO#N or issue:N), q:<name> or q:<id>, probe:<name>:<argument> or after:<time> it no longer needs"
        )]
        on: Needed,
    },
    #[command(
        about = "Owner: add, list and show questions, which hold back the units that need them until answered or withdrawn",
        subcommand
    )]
    Question(QuestionCommand),
    #[command(
        about = "Owner: answer a question, once and for good; prints the units this makes claimable",
        after_help = "A question with options is answered with one of their keys; one without options with none. The answer reaches every unit that needs the question, in cx.answers()."
    )]
    Answer {
        #[arg(
            value_name = "QUESTION",
            help = "The question: its name or id, with or without q:"
        )]
        question: QuestionRef,
        #[arg(help = "The key of the option chosen, when the question offers options")]
        key: Option<String>,
        #[arg(long, alias = "why", help = "Why this answer")]
        note: String,
    },
    #[command(
        about = "Owner: withdraw a question that no longer needs an answer; the units that need it go ahead, told it was withdrawn"
    )]
    Withdraw {
        #[arg(
            value_name = "QUESTION",
            help = "The question: its name or id, with or without q:"
        )]
        question: QuestionRef,
        #[arg(long, alias = "why", help = "Why it is withdrawn")]
        note: String,
    },
    #[command(
        about = "List the units that are not done or dropped, by what happens next: claimed and landing, waiting, stuck, queued in the order lanes claim them, then parked; the last line counts the done and dropped ones left out",
        after_help = "Queued units a lane can claim now come before those that still wait on something.\n\n--json leaves out no unit unless --state, --kind, --label or --since does, and always lists in queue order, as --all does."
    )]
    List(ListArgs),
    #[command(
        about = "Show one unit, its pull request, branch, work tree and last session's output file, how each session, review and check of its last attempt ended and where its output is, the model and effort each session of every attempt was started with, and every transition it went through",
        after_help = "Under the title are the last pull request opened for it, the branch with its newest commit in this checkout, the work tree and the output file of the last session or review. One that does not exist has no line.\n\nTimes are this machine's, to the second, with the date and zone only where the day or the clock's offset changes. A time a unit needs is written as tracker need takes it.\n\nRenewals of one claim with nothing between them are one row, at the time of the first, with their number and the time of the last. A long actor's name is clipped, and names that look the same once clipped are numbered.\n\nUnder sessions, each model and effort is the one the session or review was started with, as recorded then, with where it came from: a setting for the unit, its kind or the run, the program, the worker's default, or the provider's default when the worker names none. When a setting has changed since the last one started, or since one that still runs did, a line says what the next one starts with. A worker that changes brings its own model and effort, which are not named.\n\n--json holds every transition as a row of its own, the full names, and times in UTC."
    )]
    Show {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
    },
    #[command(
        about = "List every step a unit's attempt took: when it started, how long it lasted, how much of that was waiting and for what, and how it ended",
        after_help = "Without --attempt or --all it lists the last attempt. A step is one thing the unit's program did: a session, a check, a review, a push. STEP is the number session UNIT --step takes. A step of a kind this wf does not know is listed under its own name.\n\nTOOK is the whole length of the step, and WAITED the part of it that was a wait for room (memory, a slot or disk space), a build, usage of the plan, GitHub, the owner, or a job, another unit or a time. A check that waited ten minutes for room and ran five took 15m and waited 10m. A wait for room or a build that lies in no step has a line of its own, between steps. Times are cut to whole seconds. spent unit adds the same times up, where the factory has that command.\n\nA session that came after a failed check, a review that sent the work back or what a pull request needed is a repair. One that carried on where the last one did not finish is continued. A step with no end is unfinished, because it still runs or because its lane ended, and counts until the next step or the end of its attempt. A lane that takes it up again ends the same step.\n\nWith --json it prints one object with the fields unit, title and steps. A step has attempt, step (null between steps), kind (null between steps), name, given, started_at, ms, waited (each with for and ms), finished, ended, reused and said. given is what the step was asked, with each long text cut to its start. ended is the outcome as recorded and said the first line of the reason or report, each null when there is none."
    )]
    Steps {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(
            long,
            conflicts_with = "all",
            help = "The steps of this attempt, counted from 1, in place of the last"
        )]
        attempt: Option<u32>,
        #[arg(long, help = "The steps of every attempt")]
        all: bool,
    },
    #[command(
        about = "Estimate when units will be done, from how long the last finished units of their kind took",
        after_help = format!("Each answer is two times: by the first, half of such units would be done, and by the second, nine in ten. A length runs from a unit's first claim to its end, with every wait and repeat in it, over the last {LAST_FINISHED} units of the kind that finished; with fewer than {LEAST_FINISHED} there is no time. The queue is played forward many times over the lanes that run now, in the order they claim, with needs, a lane's pause for usage, each kind's and unit's own pause level and the run's stop time respected. A unit held by its level starts once the plan's window resets. A queued unit that needs an answer, a probe or a unit with no time has no time either, and what it waits on is named. The same holds for a suspended session that only the owner or a unit with no time can wake. One suspended on a job or on any other probe has a time, from what is left of earlier lengths, since those count such waits too. Issues no unit exists for yet are not counted, though lanes may take them first. It is an estimate and changes nothing about what is claimed.")
    )]
    When {
        #[arg(
            value_name = VALUE_NAME,
            required_unless_present = "all",
            conflicts_with = "all",
            help = format!("The units, each by {SPELLINGS}; with more than one, also when all of them are done")
        )]
        ids: Vec<UnitName>,
        #[arg(long, help = "Every queued unit, in the order lanes claim")]
        all: bool,
    },
    #[command(
        about = "Wait until a unit is done, stuck, parked or dropped, or has a question open for the operator, and say which",
        after_help = format!("With several units it ends with the first of them to get there, and tells every one that is there by then. With --all it ends once each of them is there at the same time. A unit that is there already ends the wait at once. One put back into the queue, for example after a refused landing, goes on and does not end it.\n\nFor each unit it prints the commit it landed as, the reason it is stuck, parked or dropped, or each open question with its options and the command that answers it. A question counts when the unit asked it, needs it or waits on it, also when it takes its default by itself later. A unit that goes on is listed with its state.\n\nExits 0 when every unit that got there is done, {NEEDS_SOMEBODY_EXIT} when one of them is stuck, parked or dropped or has a question open, and {TIME_OVER_EXIT} when --for passed first. Any other code means the wait itself failed. Run in the background by a session, it wakes the session when it ends.\n\nWhen no run is open it says so on stderr at the start and waits all the same. It changes nothing. For whatever wakes the operator anywhere in the factory use news --wait, and for a job use job wait.\n\nWith --json it prints one object with the fields ended (done, needs_somebody or time_over) and units. Each unit has unit, title, stands (done, dropped, stalled or going) with what belongs to it, such as landed, note or state, and questions when any is open.")
    )]
    Wait {
        #[arg(
            required = true,
            value_name = VALUE_NAME,
            help = format!("The units, each by {SPELLINGS}")
        )]
        ids: Vec<UnitName>,
        #[arg(
            long,
            help = "Wait until every one of the units is there, not only the first"
        )]
        all: bool,
        #[arg(
            long = "for",
            value_name = "DURATION",
            value_parser = parse_duration,
            help = "Give up after this long, such as 90s, 30m or 2h; waits for good when left out"
        )]
        length: Option<SignedDuration>,
    },
    #[command(
        about = "Claim the oldest queued unit, after returning any claim whose lease ran out and whose lane is gone"
    )]
    Claim {
        #[arg(
            long,
            help = "Who is claiming: the name later commands log as the actor"
        )]
        holder: String,
        #[arg(long, default_value = "30m", value_parser = parse_duration, help = "How long the claim holds without a renew, such as 90s, 30m or 2h")]
        ttl: SignedDuration,
    },
    #[command(about = "Extend the lease of a unit you hold")]
    Renew {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, default_value = "30m", value_parser = parse_duration, help = "The new lease, counted from now, such as 90s, 30m or 2h")]
        ttl: SignedDuration,
    },
    #[command(about = "Mark a unit you hold as done")]
    Finish {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, default_value = "", help = "What was done")]
        note: String,
    },
    #[command(
        about = "Hand a unit you hold back to the queue; on its last attempt it goes to stuck instead"
    )]
    Release {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, help = "Why the unit goes back")]
        reason: String,
    },
    #[command(about = "Hand a unit you hold to the owner as stuck")]
    Escalate {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, help = "What the owner needs to decide")]
        reason: String,
    },
    #[command(
        about = "Owner: put a stuck unit back in the queue, or end the attempt a lane works on and have the unit begun again",
        after_help = "A unit a lane works on is called off as by tracker park: it is requeueing until its lane has stopped the session and the unit's jobs and committed the work tree to the unit's branch. Then it is queued ahead of the others of its priority, the attempt does not count, and the next free lane begins it from its branch, with the note. A unit that finishes or lands first is done. The command returns once the call is recorded; --wait waits for the end. A unit whose work waits to land or is being landed is refused, and the refusal names the command that fits. To say something to a session and let it go on, use tracker tell."
    )]
    Requeue {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(
            long,
            value_name = "N",
            help = "Give the unit this many attempts from now on, in place of what it had left. It may be more than the factory's limit. Without it the attempts already made still count, and a unit that used them up gets one more"
        )]
        attempts: Option<NonZeroU32>,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why it goes back and what to do differently: Cx::previous_attempt gives it to the next attempt's program"
        )]
        note: String,
        #[arg(
            long,
            value_name = "DURATION",
            value_parser = parse_duration,
            help = "When a lane works the unit, wait this long at most, such as 2m, for its attempt to end, and say how it did. Past it the command fails and the call stands"
        )]
        wait: Option<SignedDuration>,
    },
    #[command(
        about = "Owner: record what was tried on a queued, waiting, stuck or parked unit without moving it",
        after_help = "While the unit is stuck, status lists its notes and requeues since it first stuck for the same cause with no hand-off, finish or landing between. News tells nothing for a note. Cx::previous_attempt gives it to the next attempt's program with the notes of requeue, park, unpark and recall, as what the owner said."
    )]
    Note {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(
            value_parser = clap::builder::NonEmptyStringValueParser::new(),
            help = "What was tried, such as \"restarted the proxy\""
        )]
        text: String,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why you recorded what was tried"
        )]
        note: String,
    },
    #[command(
        about = "Owner: correct the title or body of a queued, stuck or parked unit; its history keeps the old text",
        after_help = "The next attempt works from the new text, and tracker show has the text as it was under the unit's history. A unit an attempt works on or waits in is refused, since its program goes on from the text it was claimed with, and the message says what to do instead. The payload and the key are fixed once a unit is added. A unit made from a GitHub issue is refused: its text is read from the issue when an attempt starts, so edit the issue."
    )]
    Edit {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(
            long,
            required_unless_present_any = ["body", "body_file", "payload"],
            help = "The new title; left as it is without this"
        )]
        title: Option<String>,
        #[arg(
            long,
            help = "The new body, in full; left as it is without this or --body-file"
        )]
        body: Option<String>,
        #[arg(
            long,
            value_name = "FILE",
            conflicts_with = "body",
            help = "Read the new body, in full, from this file"
        )]
        body_file: Option<PathBuf>,
        #[arg(
            long,
            value_name = "JSON",
            hide = true,
            allow_hyphen_values = true,
            help = "Refused: a payload is fixed once its unit is added"
        )]
        payload: Option<String>,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why it is edited: Cx::previous_attempt gives it to the next attempt's program"
        )]
        note: String,
    },
    #[command(
        about = "Owner: tell the session running on a unit something, in the next answer a wf tool gives it",
        after_help = "The text comes in front of that answer, whatever tool it is, marked as from the person who runs the factory, and is given once. A review running on the unit is told in the same way. If the session ends without another call, or has just submitted, the unit's next session or review gets the text in its prompt. tracker show tells when it was given. A unit with no session running is refused: use tracker note for that."
    )]
    Tell {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(
            value_parser = clap::builder::NonEmptyStringValueParser::new(),
            help = "What the session should know, such as \"the fault is in the parser, leave the printer alone\"; at most 8 KiB"
        )]
        text: String,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why you tell it, for the record: the session does not see this"
        )]
        note: String,
    },
    #[command(
        about = "Owner: set a queued, claimed, stuck or waiting-to-land unit aside until it is unparked, its work kept for the next attempt, or an issue no lane has taken yet",
        after_help = "An issue with no unit is parked under its number, on this machine only: nothing is written to GitHub, so it keeps its label, lanes elsewhere can still take it, and status lists it among the issues held back, with who parked it and why. Lanes here pass over it until tracker unpark, or until the length given with --for has passed. Parking it again gives it a new note and length. Once it has a unit all the same, for example because a session took it by name, it is parked no more.\n\nA unit a lane works on is called off: it is parking until its lane has stopped the session and the unit's jobs and committed the work tree to the unit's branch. Then it is parked, the attempt does not count, and the lane takes another unit. A unit that finishes or lands first is done. The command returns once the call is recorded; --wait waits for the end. A unit the lander is landing is recalled instead."
    )]
    Park {
        #[arg(
            value_name = VALUE_NAME,
            help = "The unit by its id or key, or the issue, which needs no unit yet, as OWNER/REPO#N or issue:N"
        )]
        id: UnitName,
        #[arg(
            long = "for",
            value_name = "LENGTH",
            conflicts_with = "wait",
            value_parser = parse_duration,
            help = "Only for an issue with no unit: how long it stays parked, such as 12h, before lanes may take it again by themselves; without it, until tracker unpark"
        )]
        length: Option<SignedDuration>,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why it waits: Cx::previous_attempt gives it to the next attempt's program"
        )]
        note: String,
        #[arg(
            long,
            value_name = "DURATION",
            value_parser = parse_duration,
            help = "When a lane works the unit, wait this long at most, such as 2m, for its attempt to end, and say how it did. Past it the command fails and the call stands"
        )]
        wait: Option<SignedDuration>,
    },
    #[command(
        about = "Owner: stop the landing of a unit the lander is landing; it ends parked with its candidate kept, or done if the push already landed",
        after_help = "A unit still waiting to land is parked or dropped instead."
    )]
    Recall {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why it is recalled: Cx::previous_attempt gives it to the next attempt's program"
        )]
        note: String,
    },
    #[command(
        about = "Owner: put a parked unit back in the queue, or let lanes take a parked issue again"
    )]
    Unpark {
        #[arg(
            value_name = VALUE_NAME,
            help = "The unit by its id or key, or the parked issue as OWNER/REPO#N or issue:N"
        )]
        id: UnitName,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why it goes back and what to do differently: Cx::previous_attempt gives it to the next attempt's program"
        )]
        note: String,
    },
    #[command(
        about = "Take what a landed unit changed out of the branch again, by a new unit that goes through the same check",
        after_help = "The revert is made on a ref of its own, refs/wf/undo/t<ID>, and only when every commit between where the unit's landed work begins and ends is recorded as its own, such as a direct landing of one commit or a squashed pull request. A unit that began on, merged or picked work the branch did not hold yet gets none, and neither does the unit whose work that was. A new unit of the kind the factory names with undoes_with starts from it, is told why, what the old unit reported and which later units touched the same files, and is checked and landed like any other. Where the revert conflicts, or wf is not sure what is the unit's own, none is made: the new unit is told which files or commits and starts from the branch, so its session takes the change out. A factory that names no kind gets the ref and no unit. The branch is not moved back and no issue is reopened.\n\nNot seen: work of another unit that a session wrote anew in other words or files, and later changes that landed from another machine, whose units are not in this store."
    )]
    Undo {
        #[arg(value_name = VALUE_NAME, help = format!("The landed unit: {SPELLINGS}"))]
        id: UnitName,
        #[arg(
            long,
            alias = "why",
            value_parser = clap::builder::NonEmptyStringValueParser::new(),
            help = "Why it is taken out: the new unit's session reads it"
        )]
        note: String,
    },
    #[command(
        about = "Owner: mark a stuck or parked unit done because its change has already landed",
        after_help = "wf fetches the factory's branch and looks for proof: a merged pull request of the unit, squashed or not, or the commit the unit last tried to land being on the branch. With proof it records the commit that landed, and the units that need this one are freed as after any landing. Without it the unit stays as it is, unless --on-my-word is given."
    )]
    Done {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "How it landed, or why it counts as done: tracker show and the units that need it have it"
        )]
        note: String,
        #[arg(
            long,
            help = "Mark it done also when wf finds no proof that it landed. No commit is recorded then, and tracker show says on whose word it is done"
        )]
        on_my_word: bool,
    },
    #[command(
        about = "Owner: drop a queued, claimed, stuck, parked or waiting-to-land unit for good",
        after_help = "A dropped unit's work is not kept: its work tree and its branch are deleted, with what has not landed. tracker park keeps them. A unit a lane works on is called off, and is dropping until its lane has stopped the session and the unit's jobs. Then it is dropped and the lane takes another unit. A unit that finishes or lands first is done. The command returns once the call is recorded; --wait waits for the end."
    )]
    Drop {
        #[arg(value_name = VALUE_NAME, help = UNIT)]
        id: UnitName,
        #[arg(long, alias = "why", default_value = "", help = "Why it is dropped")]
        note: String,
        #[arg(
            long,
            value_name = "DURATION",
            value_parser = parse_duration,
            help = "When a lane works the unit, wait this long at most, such as 2m, for its attempt to end, and say how it did. Past it the command fails and the call stands"
        )]
        wait: Option<SignedDuration>,
    },
}

impl TrackerCommand {
    pub fn owner_act(&self) -> Option<OwnerAct<'_>> {
        let (action, note) = match self {
            TrackerCommand::Requeue { note, .. } => (OwnerAction::Requeue, note),
            TrackerCommand::Note { note, .. } => (OwnerAction::Note, note),
            TrackerCommand::Edit { note, .. } => (OwnerAction::Edit, note),
            TrackerCommand::Tell { note, .. } => (OwnerAction::Tell, note),
            TrackerCommand::Park { note, .. } => (OwnerAction::Park, note),
            TrackerCommand::Unpark { note, .. } => (OwnerAction::Unpark, note),
            TrackerCommand::Recall { note, .. } => (OwnerAction::Recall, note),
            TrackerCommand::Done { note, .. } => (OwnerAction::Done, note),
            TrackerCommand::Drop { note, .. } => (OwnerAction::Drop, note),
            TrackerCommand::Prioritize { note, .. } => (OwnerAction::Prioritize, note),
            TrackerCommand::Exempt { note, .. } => (OwnerAction::Exempt, note),
            TrackerCommand::Unexempt { note, .. } => (OwnerAction::Unexempt, note),
            TrackerCommand::Answer { note, .. } => (OwnerAction::Answer, note),
            TrackerCommand::Withdraw { note, .. } => (OwnerAction::Withdraw, note),
            _ => return None,
        };
        Some(OwnerAct { action, note })
    }

    pub fn name(&self) -> &'static str {
        match self {
            TrackerCommand::Add { .. } => "tracker add",
            TrackerCommand::List(_) => "tracker list",
            TrackerCommand::Show { .. } => "tracker show",
            TrackerCommand::Steps { .. } => "tracker steps",
            TrackerCommand::When { .. } => "tracker when",
            TrackerCommand::Wait { .. } => "tracker wait",
            TrackerCommand::Claim { .. } => "tracker claim",
            TrackerCommand::Renew { .. } => "tracker renew",
            TrackerCommand::Finish { .. } => "tracker finish",
            TrackerCommand::Release { .. } => "tracker release",
            TrackerCommand::Escalate { .. } => "tracker escalate",
            TrackerCommand::Requeue { .. } => "tracker requeue",
            TrackerCommand::Note { .. } => "tracker note",
            TrackerCommand::Edit { .. } => "tracker edit",
            TrackerCommand::Tell { .. } => "tracker tell",
            TrackerCommand::Park { .. } => "tracker park",
            TrackerCommand::Recall { .. } => "tracker recall",
            TrackerCommand::Unpark { .. } => "tracker unpark",
            TrackerCommand::Undo { .. } => "tracker undo",
            TrackerCommand::Done { .. } => "tracker done",
            TrackerCommand::Drop { .. } => "tracker drop",
            TrackerCommand::Need { .. } => "tracker need",
            TrackerCommand::Label { .. } => "tracker label",
            TrackerCommand::Prioritize { .. } => "tracker prioritize",
            TrackerCommand::Exempt { .. } => "tracker exempt",
            TrackerCommand::Unexempt { .. } => "tracker unexempt",
            TrackerCommand::Unneed { .. } => "tracker unneed",
            TrackerCommand::Question(question) => question.name(),
            TrackerCommand::Answer { .. } => "tracker answer",
            TrackerCommand::Withdraw { .. } => "tracker withdraw",
        }
    }
}
