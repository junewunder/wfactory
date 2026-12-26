use machines::Machine;
use machines::move_out::Event as Change;
use wf::Hand;
use wf::hook::{Answer, Event, Moment, StateDir};

use super::Move;
use crate::kept::Folder;
use crate::note::Session;

pub const MOVED_OUT: &str = "moved out of a shared checkout";
const NAMED_AT_MOST: usize = 10;

impl Move {
    fn is_news_for(&self, event: &Event) -> bool {
        let is_told = event
            .subagent
            .as_ref()
            .is_some_and(|subagent| self.told_subagents.contains(subagent));
        self.state.on(Change::Tell).is_some() && !is_told
    }

    fn in_words(&self) -> String {
        let checkout = self.checkout.display();
        let folder = self.folder.display();
        let mut said = format!(
            "The uncommitted changes of this session were moved out of {checkout}, which others use too, and are no longer there. They are committed on the branch {} in a work tree of its own: {folder}. Go on there: change to that folder and name files by their paths in it.",
            self.branch
        );
        if !self.stays.is_empty() {
            let mut names: Vec<String> = self
                .stays
                .iter()
                .take(NAMED_AT_MOST)
                .map(|stays| stays.path.0.display().to_string())
                .collect();
            if self.stays.len() > names.len() {
                names.push(format!("{} more", self.stays.len() - names.len()));
            }
            said.push_str(&format!(
                " These stayed in {checkout}, since they may not be this session's alone: {}.",
                names.join(", ")
            ));
        }
        said
    }
}

pub fn has_news_for(event: &Event, state_dir: &StateDir) -> bool {
    let is_at_a_call = matches!(
        event.moment,
        Moment::BeforeTool(_) | Moment::AfterTool { .. }
    );
    if !is_at_a_call || !event.lets_the_agent_be_told() || crate::is_of_a_lane(event) {
        return false;
    }
    let moves = state_dir
        .find()
        .and_then(|dir| Move::those_of(&Folder::of(&dir), &Session::of(event)));
    match moves {
        Ok(moves) => moves.iter().any(|moved| moved.is_news_for(event)),
        Err(_) => true,
    }
}

pub fn tell_of_the_new_folder(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let folder = Folder::of(hand.state_dir());
    let locked = folder.lock()?;
    let mut news = Vec::new();
    for mut moved in Move::those_of(&folder, &Session::of(event))? {
        if !moved.is_news_for(event) {
            continue;
        }
        match &event.subagent {
            Some(subagent) => {
                moved.told_subagents.push(subagent.clone());
                moved.keep(&locked)?;
            }
            None => moved.moves(Change::Tell, &locked)?,
        }
        news.push(moved.in_words());
    }
    if news.is_empty() {
        return Ok(Answer::Nothing);
    }
    Ok(Answer::ForAgent(news.join("\n\n")))
}
