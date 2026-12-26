use anyhow::Context;
use lane::AskedHolder;

use crate::commands::{Call, open_store};
use crate::output::Render;
use crate::unit_name::UnitName;

pub(super) fn ask_holder(which: &UnitName, call: Call<'_>) -> anyhow::Result<()> {
    let key = call.issue_key(which)?;
    let drafts = call.factory.drafts.context(
        "this command knows no factory checkout and GitHub to ask through: run it as the factory's own command, from the checkout its lanes work",
    )?;
    let store = open_store(call.state_dir, call.now)?;
    call.out
        .show(&lane::ask_holder(&store, drafts, &key, call.now)?)
}

impl Render for AskedHolder {
    fn human(&self) -> String {
        self.to_string()
    }
}
