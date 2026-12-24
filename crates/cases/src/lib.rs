mod also_told;
mod asked;
mod check;
mod cut;
mod evidence;
mod export;
mod facts;
mod fingerprint;
mod git;
mod given;
mod journal;
mod known;
mod leaks;
mod left_running;
mod linked;
mod list;
mod manifest;
mod materialize;
mod named_results;
mod owner_choice;
mod pack;
mod referred;
mod relay;
mod removal;
mod seal;
mod show;
mod source;
mod split;
mod synthetic;
mod test_paths;
mod trial;
mod validate;

use wf::Factory;
use wf::Handler::{WithStore, WithoutStore};
use wf::clap::Command;

pub use asked::{Asked, RecordedAnswer, Reply};
pub use check::{Candidate, Checked, check};
pub use cut::{Cut, CutCase, cut};
pub use evidence::keep_only_evidence;
pub use given::{Field, GIVEN_FILE, Given};
pub use journal::{Choice, Kept};
pub use known::{
    kept_texts, known_title, recorded_answer, refuse_held_out, sealed_paths, trial_gate,
};
pub use leaks::{Answer, Bounds, Reached, Reason, Tried, bounds_of, reached};
pub use left_running::NotStopped;
pub use linked::{Linked, LinkedIssue, Listed, Parent};
pub use materialize::{
    ASSIGNMENT_DIR, CASES_DIR, Materialized, REPO_DIR, materialize, materialize_at,
    materialize_from, record,
};
pub use pack::{GIVEN_CHECKSUM_FILE, Packed, pack};
pub use referred::LeftOut;
pub use show::{Shown, show};
pub use split::{Split, Use, assigned_split, refuse_goals_on_both_sides};
pub use trial::{
    Begun, Resumed, TRIAL_ARM, Trial, TrialEnded, begun, reached_in_trial, state_dir_in,
};
pub use validate::{Expected, Run, Standing, VALIDITY_FILE, Validity, validate};

pub fn register(factory: Factory) -> Factory {
    factory.subcommands(
        Command::new("case")
            .about("Work with cases, each a past assignment frozen or a synthetic one, named by a file cases/<id>.toml"),
        check::NO_VERDICT,
        [
            (list::command(), WithoutStore(list::run)),
            (cut::command(), WithStore(cut::run)),
            (materialize::command(), WithStore(materialize::run)),
            (pack::command(), WithStore(pack::run)),
            (show::command(), WithStore(show::run)),
            (export::command(), WithoutStore(export::run)),
            (source::command(), WithoutStore(source::run)),
            (check::command(), WithStore(check::run)),
            (seal::command(), WithStore(seal::run)),
            (validate::command(), WithStore(validate::run)),
            (leaks::command(), WithoutStore(leaks::run)),
        ],
    )
}
