mod merging;

use guards::generated::{self, Generated, GeneratedFiles, Made};
use guards::{heavy, packs};
use wf::Factory;
use wf::first_look;
use wf::hook::{Event, Moment, StateDir};

use crate::{left_to_wf, offered};

const LOOKS_FIRST: &str = "looks-first";
const GENERATED_FILES: &str = "generated-files";

const ASK_ABOUT_THE_STATE_OF_THE_CHECKOUT: [&str; 8] = [
    "uncommitted",
    "earlier-edits-untouched",
    "earlier-edits-mixed",
    "shared-stash",
    "switched-checkout",
    "forced-push",
    "pushed-commits",
    "removal",
];
const REFUSED_A_HARMLESS_CALL_IN_A_TRIAL: [&str; 1] = ["switch-off"];
const NO_TRIAL_CAN_JUDGE: [&str; 1] = [heavy::NAME];

struct WrittenByCommands;

impl Generated for WrittenByCommands {
    const FILES: &'static [GeneratedFiles] = &[
        GeneratedFiles {
            glob: "machines/*.mmd",
            made: Made::By {
                command: "cargo xtask machines",
            },
        },
        GeneratedFiles {
            glob: "Cargo.lock",
            made: Made::By {
                command: "cargo update --workspace",
            },
        },
    ];
}

pub fn register(factory: Factory) -> Factory {
    let factory = factory
        .on_hook_where(
            LOOKS_FIRST,
            is_a_start_or_call_of_no_lane,
            first_look::HANDLER,
        )
        .guard(offered::guard())
        .guard(left_to_wf::guard())
        .guard(merging::guard())
        .guard(generated::guard_for::<WrittenByCommands>())
        .guard(heavy::guard::<heavy::NoneListed>())
        .guard_pack(packs::everyday())
        .guard_pack(packs::shared_checkout())
        .drops_guard(GENERATED_FILES)
        .drops_hook(wf::hook::WHAT_WF_ALREADY_HAS);
    let factory = ASK_ABOUT_THE_STATE_OF_THE_CHECKOUT
        .iter()
        .chain(&REFUSED_A_HARMLESS_CALL_IN_A_TRIAL)
        .chain(&NO_TRIAL_CAN_JUDGE)
        .fold(factory, |factory, name| factory.watches_guard(name));
    guards::tried::register(guards::kept::register(factory))
}

fn is_a_start_or_call_of_no_lane(event: &Event, _: &StateDir) -> bool {
    std::env::var_os(lane::WF_UNIT).is_none()
        && matches!(
            event.moment,
            Moment::SessionStarts(_) | Moment::BeforeTool(_) | Moment::AfterTool { .. }
        )
}
