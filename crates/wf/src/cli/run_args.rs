use clap::{ArgGroup, Args};
use jiff::SignedDuration;

use super::parsers::{parse_grantable, parse_kind_count, parse_only_label};

#[derive(Debug, Args)]
#[command(group = ArgGroup::new("session_setting").multiple(true).args(["model", "effort"]))]
pub struct UpArgs {
    #[arg(
        long,
        conflicts_with = "kind",
        help = "How many lanes to run; needed to start a run unless --kind or --like-last is given, and changes an open one; a lane --kind never named takes the factory's first kind of lane"
    )]
    pub lanes: Option<u32>,
    #[arg(
        long,
        value_name = "KIND=N",
        value_parser = parse_kind_count,
        help = "Run N lanes of this kind of lane, such as issues=1; repeat for more kinds; together they say how many lanes run and which kind each is"
    )]
    pub kind: Vec<(String, u32)>,
    #[arg(long, value_parser = crate::up::parse_until, help = "When lanes stop claiming: a time of day such as 07:30, a date and time such as 2026-12-10T07:30, a length such as 8h, or none for no stop time; a new run has none, an open run keeps its own unless it has passed")]
    pub until: Option<crate::up::Until>,
    #[arg(
        long,
        value_name = "true|false",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        help = "End the run by itself once it is out of work, as down would: no unit is worked or waits to land, none waits on anything but you, and for 5 minutes no lane has found one to take. A look at GitHub that failed or did not read every issue does not count, and neither does one while new claims are held. Units left waiting on you do not keep it up, and neither does a pull request that only a person can move, such as one that waits for a review or for a cancelled check to be started again. News names them. With --until too, the first to come ends it. A new run stays up, an open run keeps its answer, and =false has it stay up again"
    )]
    pub until_empty: Option<bool>,
    #[arg(
        long,
        value_name = "START-END",
        value_parser = crate::up::parse_hours,
        help = "Lanes start new work only between these times of the day in this machine's time zone, such as 22:00-08:00, or none for all day. Outside them the run stays open: sessions running then go on, what was started finishes and lands, and lanes claim again when the hours begin. status says until when. --until still ends the run. A new run has none, an open run keeps its own"
    )]
    pub hours: Option<tracker::ClaimHours>,
    #[arg(
        long,
        value_name = "N",
        value_parser = crate::up::parse_queue_cap,
        help = "Lanes claim nothing new while this many changes wait to land, such as 14, or factory for the number the factory sets. On an open run each lane goes by it from its next look. A lower number hands nothing back: lanes only wait for longer. A new run has none of its own, an open run keeps its own"
    )]
    pub queue_cap: Option<tracker::NewQueueCap>,
    #[arg(
        long,
        value_name = "LABEL",
        value_parser = parse_only_label,
        help = "Lanes take only units carrying this label; repeat to take units carrying any of them; all takes units whatever their labels"
    )]
    pub only: Vec<String>,
    #[arg(
        long,
        value_name = "true|false",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        help = "Limit lanes declared with Factory::issue_lane to issues you approved or that are assigned to you, using the signed-in GitHub account. If the run has any lanes, including working goal lanes, at least one must be an issue lane. Other kinds of lane are unaffected. Assigned issues still need approval. Taking an issue by key skips this filter. New runs take any approved issue. An open run keeps its choice until you change it with --mine or --mine=false"
    )]
    pub mine: Option<bool>,
    #[arg(long, value_parser = crate::up::parse_grace, help = "How long sessions still running at the stop time get to finish before they are stopped, such as 20m or 0s; 20m for a new run, and an open run keeps its own unless its stop time has passed")]
    pub grace: Option<SignedDuration>,
    #[arg(
        long,
        help = "Change nothing: say which run up would open, or what it would change in the open one and in its settings, and fail as up would where it refuses. Then list each unit in flight, landings included, and what this wf build does with it once the lanes and landers move onto it, whether it carries on, keeps its session, or is handed back to start over"
    )]
    pub dry_run: bool,
    #[arg(
        long,
        conflicts_with = "dry_run",
        help = "Go on even when this wf build or a changed setting hands units in flight back to start over or makes them diverge and go stuck, losing their sessions' work; without it, up stops and lists them"
    )]
    pub hand_back: bool,
    #[arg(
        long,
        value_name = "LENGTH",
        value_parser = crate::up::parse_when_quiet,
        conflicts_with_all = ["dry_run", "hand_back"],
        help = "Wait up to this long, such as 2h, until this wf build and any changed setting hand no unit in flight back and make none diverge, then move the lanes onto it; when the time or --until runs out first, up moves nothing and lists the units still in the way. A run that stops claiming during the wait, at its stop time or by down, stays stopped, and up moves nothing. A unit that waits for your answer is waited for too"
    )]
    pub when_quiet: Option<SignedDuration>,
    #[arg(
        long,
        requires = "when_quiet",
        help = "While --when-quiet waits, lanes claim nothing new, so a busy run gets to a quiet moment: sessions finish, waiting units resume and land, and a lane still claims a queued unit that one in flight waits for. Lanes claim again once the run has moved, and at once on the old wf build when up gives up, is stopped or dies. status says that claims are held, and until when at the latest. Lanes on a wf build without this option claim on"
    )]
    pub hold_claims: bool,
    #[arg(
        long,
        value_name = "NAME",
        help = "Let this environment variable, which the factory passes to its lanes, change or go in the open run; repeat for more. Without it, up refuses when one would, and names it. PATH and HOME need none"
    )]
    pub change_setting: Vec<String>,
    #[arg(
        long,
        help = "Keep every environment variable the open run passes to its lanes as the run has it, whatever this shell holds, and list this shell's values that were ignored. Those --change-setting names come from this shell. PATH and HOME come from this shell as always. Refused when no run is open or its keeper's service cannot be read"
    )]
    pub keep_settings: bool,
    #[arg(
        long,
        value_name = "true|false",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        help = "Keep the factory's stack lander with this run, which lands the finished pull requests of every machine: give it to one machine's run only, as a second would gate the same work again and land nothing ungated, and nothing refuses it. A new run keeps none unless told; an open run keeps its answer, and =false gives the job up once the gate running now is through. merge-here moves it from one machine to another"
    )]
    pub stack_lander: Option<bool>,
    #[arg(
        long,
        value_name = "MODEL",
        help = "The model the run's sessions start with, as settings set --model takes it: it is there before a lane claims, ends with the run, and needs --note, and --worker in a factory with more than one worker. An open run keeps what is not named, and a session that runs keeps what it started with"
    )]
    pub model: Option<String>,
    #[arg(
        long,
        value_name = "EFFORT",
        help = "How hard the model thinks in the run's sessions: low, medium, high, xhigh or max. It is set as --model is, for every worker unless --worker names one"
    )]
    pub effort: Option<tracker::Effort>,
    #[arg(
        long,
        value_name = "WORKER",
        requires = "session_setting",
        help = "Set --model and --effort only for sessions of this worker, by the name the factory gave it, or default for the one with no name"
    )]
    pub worker: Option<String>,
    #[arg(
        long,
        conflicts_with = "keep_settings",
        help = "Start a run the way the last one on this machine ran: its lanes, kinds, labels, hours, queue cap, grace, session settings, --mine, --until-empty and stack lander, and the environment variables it passed to its lanes, whatever this shell holds. Its stop time is never taken over: give --until, or the run has none. An option given beside it replaces that part, and --change-setting NAME takes that variable from this shell. PATH and HOME come from this shell as always. The values of variables that may be secret are not kept, so set those in this shell: up names the ones it misses. It prints what it takes over before it starts. Refused when a run is open or none has ended here"
    )]
    pub like_last: bool,
    #[arg(
        long,
        conflicts_with_all = ["lanes", "kind", "until", "until_empty", "hours", "queue_cap", "only", "mine", "grace", "hand_back", "when_quiet", "hold_claims", "change_setting", "keep_settings", "like_last", "stack_lander", "model", "effort", "worker"],
        help = "Move the open run back to the wf build it was on before its last move, and to the store as it stood then, which status names. It stops the lanes, landers and every session started since, brings the kept store up to date from the branches, pull requests, issues and the store it replaces, and starts the lanes on the kept wf build. A unit that landed since is done, and one with work on its branch or a pull request goes on from there or is left stuck for you with the reason. The run keeps the lanes, stop time and settings it has now. The store it replaces is set aside in set-aside in the state directory. Cut off partway, run it again to finish. With --dry-run it changes nothing and lists each unit that changed since and what becomes of it"
    )]
    pub back: bool,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why the run starts or changes; needed with --model or --effort"
    )]
    pub note: String,
}

#[derive(Debug, Args)]
pub struct GrantArgs {
    #[arg(
        required_unless_present = "list",
        requires = "action",
        help = "The id of the open run, as status shows it"
    )]
    pub run: Option<i64>,
    #[arg(
        value_parser = parse_grantable,
        requires = "note",
        help = "What to allow: drop, later-stop or wider-run"
    )]
    pub action: Option<tracker::Grantable>,
    #[arg(long, alias = "why", value_name = "WHY", help = "Why you allow it")]
    pub note: Option<String>,
    #[arg(
        long,
        conflicts_with_all = ["run", "action", "note"],
        help = "List every grant, with its run, when it was given and why"
    )]
    pub list: bool,
}

#[derive(Debug, Args)]
pub struct DownArgs {
    #[arg(
        long,
        conflicts_with = "grace",
        help = "Skip the grace period: stop sessions still running at once"
    )]
    pub now: bool,
    #[arg(long, value_parser = crate::up::parse_grace, help = "How long sessions still running and units still waiting get to finish, such as 90m or 0s, counted from when lanes stopped claiming; without it, what up or an earlier down gave")]
    pub grace: Option<SignedDuration>,
    #[arg(
        long,
        conflicts_with_all = ["now", "grace"],
        help = "End the run by itself once everything in flight has finished and landed, however long that takes. Until then lanes claim nothing new, but go on with what was started and with what a unit in flight waits for. A unit that waits for your answer does not keep the run open: it is named and left waiting. up before then keeps the run open"
    )]
    pub once_landed: bool,
    #[arg(
        long,
        value_name = "TIME",
        requires = "once_landed",
        value_parser = crate::up::parse_last_moment,
        help = "With --once-landed, the last moment for it: a time of day such as 07:30, a date and time such as 2026-12-10T07:30, or a length such as 8h. If something is still in flight then, the run's usual grace starts. A stop time of the run that comes first counts instead"
    )]
    pub latest: Option<crate::up::Until>,
    #[arg(
        long,
        help = "Change nothing: list each unit in flight and what down would do to it"
    )]
    pub dry_run: bool,
    #[arg(long, alias = "why", default_value = "", help = "Why the run stops")]
    pub note: String,
}

impl DownArgs {
    pub fn grace_given(&self) -> Option<SignedDuration> {
        if self.now {
            Some(SignedDuration::ZERO)
        } else {
            self.grace
        }
    }
}

#[derive(Debug, Args)]
pub struct MergeHereArgs {
    #[arg(
        long,
        value_name = "NAME",
        value_parser = crate::hosts::parse_machine,
        help = "The machine that merges now, as hosts list shows it"
    )]
    pub from: String,
    #[arg(
        long,
        help = "If that machine does not answer, start merging here all the same: say it only of a machine that will not come back with its run, since two would then merge. One that answers is told to stop as always"
    )]
    pub off_for_good: bool,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why another machine is to merge"
    )]
    pub note: String,
}

#[derive(Debug, Args)]
pub struct StopMergingArgs {
    #[arg(
        long,
        help = "Change nothing: say whether this machine's run keeps a stack lander and whether one runs"
    )]
    pub dry_run: bool,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why this machine is to merge no more"
    )]
    pub note: String,
}

#[derive(Debug, Args)]
pub struct RestartArgs {
    #[arg(
        value_name = "NAME",
        required = true,
        help = "A lane by its number or its name, such as 2 or lane-2, a goal lane by its own name, a lander or the stack lander, each as status names it"
    )]
    pub names: Vec<String>,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why it is started again"
    )]
    pub note: String,
}

#[derive(Debug, Args)]
pub struct HoldArgs {
    #[arg(
        long = "for",
        value_name = "LENGTH",
        value_parser = crate::up::parse_hold_length,
        help = "How long lanes claim nothing new, such as 1h; without it, until go-on"
    )]
    pub length: Option<SignedDuration>,
    #[arg(
        long,
        alias = "why",
        default_value = "",
        help = "Why lanes claim nothing new"
    )]
    pub note: String,
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    #[test]
    fn up_takes_until_none_and_only_all_alone() {
        use clap::Parser;

        use crate::cli::{FactoryCli, FactoryCommand};
        let up = |args: &[&str]| {
            let cli = FactoryCli::try_parse_from(["toy", "up"].iter().chain(args)).unwrap();
            let FactoryCommand::Up(up) = cli.command else {
                panic!("{cli:?}");
            };
            up
        };
        let now = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        let zone = jiff::tz::TimeZone::UTC;
        let cleared = up(&["--until", "none", "--only", "all"]);
        assert_eq!(
            cleared.until.unwrap().stop_time(now, &zone),
            Ok(tracker::StopTime::Clear)
        );
        assert_eq!(crate::up::only(&cleared.only), Ok(tracker::Only::Every));
        assert_eq!(
            up(&["--until", "1h"]).until.unwrap().stop_time(now, &zone),
            Ok(tracker::StopTime::At(now + SignedDuration::from_hours(1)))
        );
        assert_eq!(crate::up::only(&up(&[]).only), Ok(tracker::Only::Keep));
        let mixed = crate::up::only(&up(&["--only", "all", "--only", "docs"]).only);
        assert!(
            mixed
                .as_ref()
                .is_err_and(|why| why.contains("give it alone")),
            "{mixed:?}"
        );
        assert!(
            FactoryCli::try_parse_from(["toy", "lane", "--name", "n", "--only", "all"]).is_err()
        );
    }

    #[test]
    fn up_takes_hours_of_the_day_or_none_and_names_both_when_refusing_another_word() {
        use clap::Parser;

        use crate::cli::{FactoryCli, FactoryCommand};
        let hours = |word: &str| {
            let cli = FactoryCli::try_parse_from(["toy", "up", "--hours", word])
                .map_err(|refused| refused.to_string())?;
            let FactoryCommand::Up(up) = cli.command else {
                panic!("{cli:?}");
            };
            Ok::<_, String>(up.hours)
        };
        let night = tracker::ClaimHours::Within("22:00-08:00".parse().unwrap());
        assert_eq!(hours("22:00-08:00"), Ok(Some(night)));
        assert_eq!(hours("none"), Ok(Some(tracker::ClaimHours::AllDay)));
        for wrong in ["22:00", "8h", "08:00-08:00"] {
            let refused = hours(wrong).unwrap_err();
            assert!(
                refused.contains("22:00-08:00") && refused.contains("none"),
                "{refused}"
            );
        }
    }

    #[test]
    fn up_takes_a_queue_cap_or_the_factorys_and_refuses_zero_with_the_way_to_stop_claiming() {
        use clap::Parser;

        use crate::cli::{FactoryCli, FactoryCommand};
        let cap = |word: &str| {
            let cli = FactoryCli::try_parse_from(["toy", "up", "--queue-cap", word])
                .map_err(|refused| refused.to_string())?;
            let FactoryCommand::Up(up) = cli.command else {
                panic!("{cli:?}");
            };
            Ok::<_, String>(up.queue_cap)
        };
        let fourteen = tracker::NewQueueCap::Runs(14.try_into().unwrap());
        assert_eq!(cap("14"), Ok(Some(fourteen)));
        assert_eq!(cap("factory"), Ok(Some(tracker::NewQueueCap::Factorys)));
        let zero = cap("0").unwrap_err();
        assert!(zero.contains("use hold") && zero.contains("down"), "{zero}");
        for wrong in ["none", "-1", "1.5"] {
            let refused = cap(wrong).unwrap_err();
            assert!(!refused.contains("use hold"), "{refused}");
        }
    }

    #[test]
    fn up_waits_for_quiet_only_with_a_length_and_never_beside_dry_run_or_hand_back() {
        use clap::Parser;

        use crate::cli::{FactoryCli, FactoryCommand};
        let parsed = |words: &[&str]| {
            FactoryCli::try_parse_from(["toy", "up", "--when-quiet"].iter().chain(words))
        };
        let FactoryCommand::Up(up) = parsed(&["2h"]).unwrap().command else {
            panic!("up parses as up");
        };
        assert_eq!(up.when_quiet, Some(SignedDuration::from_hours(2)));
        assert!(!up.hold_claims, "claims are held only when asked");
        assert!(parsed(&["2h", "--hold-claims"]).is_ok());
        assert!(FactoryCli::try_parse_from(["toy", "up", "--hold-claims"]).is_err());
        for refused in [
            &[][..],
            &["0s"],
            &["2h", "--dry-run"],
            &["2h", "--hand-back"],
        ] {
            assert!(parsed(refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn up_takes_the_stack_lander_bare_or_with_an_answer_and_no_word_after_it() {
        use clap::Parser;

        use crate::cli::{FactoryCli, FactoryCommand};
        for (words, told) in [
            (&[][..], None),
            (&["--stack-lander", "--lanes", "1"], Some(true)),
            (&["--stack-lander=true"], Some(true)),
            (&["--stack-lander=false"], Some(false)),
        ] {
            let cli = FactoryCli::try_parse_from(["toy", "up"].iter().chain(words)).unwrap();
            let FactoryCommand::Up(up) = cli.command else {
                panic!("{cli:?}");
            };
            assert_eq!(up.stack_lander, told, "{words:?}");
        }
        assert!(FactoryCli::try_parse_from(["toy", "up", "--stack-lander", "false"]).is_err());
    }

    #[test]
    fn up_ends_once_out_of_work_only_when_told_and_beside_a_stop_time_too() {
        use clap::Parser;

        use crate::cli::{FactoryCli, FactoryCommand};
        for (words, told) in [
            (&[][..], None),
            (&["--until-empty", "--until", "8h"], Some(true)),
            (&["--until-empty=true"], Some(true)),
            (&["--until-empty=false"], Some(false)),
        ] {
            let cli = FactoryCli::try_parse_from(["toy", "up"].iter().chain(words)).unwrap();
            let FactoryCommand::Up(up) = cli.command else {
                panic!("{cli:?}");
            };
            assert_eq!(up.until_empty, told, "{words:?}");
        }
        assert!(FactoryCli::try_parse_from(["toy", "up", "--until-empty", "--back"]).is_err());
    }
}

#[derive(Debug, Clone, Args)]
pub struct CleanArgs {
    #[arg(
        long,
        help = "Remove what the list names; without it nothing is removed"
    )]
    pub yes: bool,
    #[arg(
        long,
        help = "Take every entry of the build cache too, also those used lately: what needs one builds it again"
    )]
    pub cache: bool,
}

#[derive(Debug, Clone, Args)]
pub struct RestoreArgs {
    #[arg(help = "The folder that backup made")]
    pub dir: std::path::PathBuf,
    #[arg(
        long,
        help = "Take the place of the state here, which is set aside whole under set-aside in the state directory"
    )]
    pub replace: bool,
    #[arg(
        long,
        help = "Give the copy an id of its own, so that its services and jobs are not those of the original on the same account"
    )]
    pub moved: bool,
}
