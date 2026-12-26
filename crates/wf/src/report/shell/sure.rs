use std::collections::{BTreeMap, BTreeSet};

use super::reading::{MOVES_THE_SHELL, Step};
use super::{Joint, Ran, Scope, Simple, Word, is_keyword};

const BLOCKS: [(&str, &str); 7] = [
    ("if", "fi"),
    ("while", "done"),
    (UNTIL, "done"),
    ("for", "done"),
    ("select", "done"),
    ("case", "esac"),
    (GROUP, "}"),
];
const UNTIL: &str = "until";
const GROUP: &str = "{";
const ENDS_A_LOOP: &str = "done";
const GOES_ON_WHEN_IT_SUCCEEDED: [&str; 2] = ["then", "do"];
const BEGINS_ANOTHER_BRANCH: [&str; 2] = ["else", "elif"];

pub(super) type Spot = (usize, usize);

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Stand {
    pub(super) piped_group: Option<Spot>,
    pub(super) folder_is_in_doubt: bool,
    pub(super) folder_is_in_doubt_around_it: bool,
    pub(super) is_only_sometimes: bool,
    pub(super) closes_what_opened_at: Option<Spot>,
}

#[derive(Default)]
struct TimesSet {
    in_all: usize,
    only_sometimes: usize,
}

pub(super) struct Sure {
    not_of: BTreeSet<String>,
    stands: Stands,
}

impl Sure {
    pub(super) fn of(steps: &[Step<'_>], scope: &Scope) -> Sure {
        let stands = Stands::of(steps, scope.folder_is_in_doubt);
        let mut times: BTreeMap<String, TimesSet> = BTreeMap::new();
        let mut set_from: Vec<(String, &Simple)> = Vec::new();
        for (step, stands) in steps.iter().zip(&stands.of_commands) {
            for (simple, stand) in step.commands.iter().zip(stands) {
                for set in Scope::default().sets(simple) {
                    let times = times.entry(set.name.clone()).or_insert_with(|| TimesSet {
                        in_all: usize::from(scope.value(&set.name).is_some()),
                        only_sometimes: 0,
                    });
                    times.in_all += 1;
                    times.only_sometimes += usize::from(stand.is_only_sometimes);
                    set_from.push((set.name, simple));
                }
            }
        }
        let mut sure = Sure {
            not_of: times
                .into_iter()
                .filter(|(_, times)| times.in_all > 1 && times.only_sometimes > 0)
                .map(|(name, _)| name)
                .chain(scope.doubtful.iter().cloned())
                .collect(),
            stands,
        };
        loop {
            let known = sure.not_of.len();
            for (name, simple) in &set_from {
                if !sure.is_sure_of(simple) {
                    sure.not_of.insert(name.clone());
                }
            }
            if sure.not_of.len() == known {
                return sure;
            }
        }
    }

    pub(super) fn not_of(&self) -> &BTreeSet<String> {
        &self.not_of
    }

    pub(super) fn of_redirects_alone(&self, step: usize) -> Stand {
        self.stands.of_redirects_alone[step]
    }

    pub(super) fn of_the_command(&self, (step, at): Spot) -> Stand {
        self.stands.of_commands[step][at]
    }

    pub(super) fn redirects_of_groups_opened_at(&self, spot: Spot) -> &[Spot] {
        self.stands
            .redirected_groups
            .get(&spot)
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn background_chains_starting_at(&self, step: usize) -> &[usize] {
        self.stands
            .background_chains
            .get(&step)
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn input_redirect_of_group(&self, spot: Spot) -> Option<&Simple> {
        self.stands.input_redirects.get(&spot)
    }

    pub(super) fn is_sure_of(&self, simple: &Simple) -> bool {
        let given = simple
            .redirects
            .iter()
            .filter_map(|(_, word)| word.as_ref());
        let on_its_input = simple.here_string.iter().chain(&simple.heredoc);
        let mut words = simple.words.iter().chain(on_its_input).chain(given);
        self.not_of.is_empty() || !words.any(|word| self.is_used_in(word))
    }

    fn is_used_in(&self, word: &Word) -> bool {
        let mut items = word.array.iter().flatten();
        word.variables
            .iter()
            .any(|used| self.not_of.contains(&used.name))
            || items.any(|item| self.is_used_in(item))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InTheChain {
    First,
    AfterAnd,
    AfterOr,
}

#[derive(Debug, Clone)]
struct BeforeChain {
    first_step: usize,
    has_moved: bool,
    is_in_doubt: bool,
}

#[derive(Debug, Clone)]
struct Level {
    opened_at: Spot,
    is_fed_by_a_pipe: bool,
    ends_with: Option<&'static str>,
    may_be_skipped: bool,
    goes_on_after_a_failure: bool,
    began_in_doubt: bool,
    has_moved: bool,
    before_chain: BeforeChain,
    at: InTheChain,
    chain_has_moved: bool,
    is_in_doubt: bool,
    is_in_doubt_after_a_success: bool,
    is_in_doubt_after_the_chain: bool,
}

impl Level {
    fn new(opened_at: Spot, is_in_doubt: bool) -> Level {
        Level {
            opened_at,
            is_fed_by_a_pipe: false,
            ends_with: None,
            may_be_skipped: false,
            goes_on_after_a_failure: false,
            began_in_doubt: is_in_doubt,
            has_moved: false,
            before_chain: BeforeChain {
                first_step: opened_at.0,
                has_moved: false,
                is_in_doubt,
            },
            at: InTheChain::First,
            chain_has_moved: false,
            is_in_doubt,
            is_in_doubt_after_a_success: is_in_doubt,
            is_in_doubt_after_the_chain: is_in_doubt,
        }
    }

    fn begins_a_chain(&mut self, first_step: usize, is_in_doubt: bool) {
        self.before_chain = BeforeChain {
            first_step,
            has_moved: self.has_moved,
            is_in_doubt,
        };
        self.at = InTheChain::First;
        self.chain_has_moved = false;
        self.is_in_doubt = is_in_doubt;
        self.is_in_doubt_after_a_success = is_in_doubt;
        self.is_in_doubt_after_the_chain = is_in_doubt;
    }

    fn goes_on_after(&mut self, joint: Joint, nth: usize) {
        match joint {
            Joint::Group => {}
            Joint::Sequence | Joint::Background => {
                self.begins_a_chain(nth, self.is_in_doubt_after_the_chain);
            }
            Joint::And => {
                self.at = InTheChain::AfterAnd;
                self.is_in_doubt = self.is_in_doubt_after_a_success;
            }
            Joint::Or => {
                self.at = InTheChain::AfterOr;
                self.is_in_doubt_after_a_success |= self.chain_has_moved;
                self.is_in_doubt = self.is_in_doubt_after_a_success;
            }
        }
    }

    fn sends_chain_to_background(&mut self, last: usize) -> usize {
        let first = self.before_chain.first_step;
        self.has_moved = self.before_chain.has_moved;
        self.begins_a_chain(last + 1, self.before_chain.is_in_doubt);
        first
    }

    fn moves(&mut self, is_in_doubt_there: bool) {
        self.has_moved = true;
        self.chain_has_moved = true;
        self.is_in_doubt_after_a_success = is_in_doubt_there || self.at == InTheChain::AfterOr;
        self.is_in_doubt_after_the_chain = is_in_doubt_there || self.at != InTheChain::First;
    }
}

struct Stands {
    of_redirects_alone: Vec<Stand>,
    of_commands: Vec<Vec<Stand>>,
    redirected_groups: BTreeMap<Spot, Vec<Spot>>,
    background_chains: BTreeMap<usize, Vec<usize>>,
    input_redirects: BTreeMap<Spot, Simple>,
}

impl Stands {
    fn of(steps: &[Step<'_>], is_in_doubt: bool) -> Stands {
        let first = Follower::through(steps, is_in_doubt, BTreeSet::new());
        if first.loops_that_move.is_empty() {
            return first.stands;
        }
        Follower::through(steps, is_in_doubt, first.loops_that_move).stands
    }
}

struct Follower {
    outermost: Level,
    levels: Vec<Level>,
    subshells: Vec<(usize, usize)>,
    known_to_move: BTreeSet<Spot>,
    loops_that_move: BTreeSet<Spot>,
    stands: Stands,
}

impl Follower {
    fn through(steps: &[Step<'_>], is_in_doubt: bool, known_to_move: BTreeSet<Spot>) -> Follower {
        let mut follower = Follower {
            outermost: Level::new((0, 0), is_in_doubt),
            levels: Vec::new(),
            subshells: Vec::new(),
            known_to_move,
            loops_that_move: BTreeSet::new(),
            stands: Stands {
                of_redirects_alone: Vec::new(),
                of_commands: Vec::new(),
                redirected_groups: BTreeMap::new(),
                background_chains: BTreeMap::new(),
                input_redirects: BTreeMap::new(),
            },
        };
        for (nth, step) in steps.iter().enumerate() {
            follower.step(nth, step);
        }
        follower
    }

    fn level(&mut self) -> &mut Level {
        self.levels.last_mut().unwrap_or(&mut self.outermost)
    }

    fn stand(&self) -> Stand {
        let mut around = std::iter::once(&self.outermost).chain(&self.levels);
        let is_in_doubt = self.levels.last().unwrap_or(&self.outermost).is_in_doubt;
        Stand {
            piped_group: self
                .levels
                .iter()
                .rev()
                .find(|level| level.is_fed_by_a_pipe)
                .map(|level| level.opened_at),
            folder_is_in_doubt: is_in_doubt,
            folder_is_in_doubt_around_it: is_in_doubt,
            is_only_sometimes: around
                .any(|level| level.may_be_skipped || level.at != InTheChain::First),
            closes_what_opened_at: None,
        }
    }

    fn step(&mut self, nth: usize, step: &Step<'_>) {
        let mut joint = Some(step.follows);
        let still_open = self
            .subshells
            .iter()
            .zip(step.subshells)
            .take_while(|((id, _), now)| id == *now)
            .count();
        let closed = self
            .subshells
            .get(still_open)
            .filter(|_| step.follows == Joint::Group && still_open == step.subshells.len())
            .map(|&(_, level)| self.levels[level].opened_at);
        self.leave_subshells(still_open);
        if let Some(redirect) = step.input_of_piped_subshell.filter(|s| s.redirects_input()) {
            self.stands
                .input_redirects
                .insert((nth, 0), redirect.clone());
        }
        for (depth, subshell) in step.subshells[still_open..].iter().enumerate() {
            self.goes_on_after(&mut joint);
            self.subshells.push((*subshell, self.levels.len()));
            let inside = Level {
                is_fed_by_a_pipe: depth == 0 && step.input_of_piped_subshell.is_some(),
                ..Level::new((nth, 0), self.level().is_in_doubt)
            };
            self.levels.push(inside);
        }
        if step.commands.is_empty() {
            self.goes_on_after(&mut joint);
        }
        self.stands.of_redirects_alone.push(Stand {
            closes_what_opened_at: closed,
            ..self.stand()
        });
        let stands = (0..step.commands.len())
            .map(|at| self.command((nth, at), step, &mut joint))
            .collect();
        self.stands.of_commands.push(stands);
        if let Some(depth) = step.background_at_depth {
            self.leave_subshells(depth);
            let first = self.level().sends_chain_to_background(nth);
            self.stands
                .background_chains
                .entry(first)
                .or_default()
                .push(nth);
        }
    }

    fn leave_subshells(&mut self, depth: usize) {
        if let Some((_, levels_outside)) = self.subshells.get(depth) {
            self.levels.truncate(*levels_outside);
            self.subshells.truncate(depth);
        }
    }

    fn goes_on_after(&mut self, joint: &mut Option<Joint>) {
        if let Some(joint) = joint.take() {
            let nth = self.stands.of_commands.len();
            self.level().goes_on_after(joint, nth);
        }
    }

    fn begins_another_branch(&mut self) {
        let nth = self.stands.of_commands.len();
        let level = self.level();
        level.begins_a_chain(nth, level.began_in_doubt || level.has_moved);
    }

    fn command(&mut self, spot: Spot, step: &Step<'_>, joint: &mut Option<Joint>) -> Stand {
        let simple = &step.commands[spot.1];
        if simple.words.first().is_some_and(|word| word.is_pattern) {
            *joint = None;
            self.begins_another_branch();
            return self.stand();
        }
        let mut closed = None;
        let mut in_doubt_around_the_block = None;
        for word in simple.words_that_steer() {
            if GOES_ON_WHEN_IT_SUCCEEDED.contains(&word) {
                *joint = None;
                let level = self.level();
                let has_failed_to_move = level.goes_on_after_a_failure && level.has_moved;
                level.begins_a_chain(
                    spot.0,
                    level.is_in_doubt_after_a_success || has_failed_to_move,
                );
            } else if BEGINS_ANOTHER_BRANCH.contains(&word) {
                *joint = None;
                self.begins_another_branch();
            } else if let Some((opens, ends_with)) = BLOCKS.iter().find(|(opens, _)| *opens == word)
            {
                let is_the_body_of_a_function = *joint == Some(Joint::Group);
                self.goes_on_after(joint);
                let is_in_doubt = self.level().is_in_doubt;
                let began_in_doubt = is_in_doubt || self.known_to_move.contains(&spot);
                self.levels.push(Level {
                    ends_with: Some(ends_with),
                    is_fed_by_a_pipe: simple.is_fed_by_a_pipe
                        && in_doubt_around_the_block.is_none(),
                    may_be_skipped: *opens != GROUP
                        || is_the_body_of_a_function
                        || simple.is_fed_by_a_pipe,
                    goes_on_after_a_failure: *opens == UNTIL,
                    ..Level::new(spot, began_in_doubt)
                });
                in_doubt_around_the_block.get_or_insert(is_in_doubt);
            } else if self.level().ends_with == Some(word) {
                *joint = None;
                closed = self.closes(step, simple).or(closed);
            }
        }
        self.goes_on_after(joint);
        let stand = self.stand();
        let stand = Stand {
            closes_what_opened_at: closed,
            folder_is_in_doubt_around_it: in_doubt_around_the_block
                .unwrap_or(stand.folder_is_in_doubt),
            ..stand
        };
        if let Some(opened_at) = closed {
            if !simple.redirects.is_empty() {
                self.stands
                    .redirected_groups
                    .entry(opened_at)
                    .or_default()
                    .push(spot);
            }
        } else if let Some(ran) = simple.moves_the_shell() {
            let is_last = spot.1 + 1 == step.commands.len();
            if step.can_move_the_shell {
                self.level()
                    .moves(stand.folder_is_in_doubt && !names_a_whole_path(&ran));
            } else if in_doubt_around_the_block.is_some() && is_last {
                self.level().moves(true);
            }
        }
        stand
    }

    fn closes(&mut self, step: &Step<'_>, simple: &Simple) -> Option<Spot> {
        let level = self.levels.pop()?;
        if level.is_fed_by_a_pipe && simple.redirects_input() {
            self.stands
                .input_redirects
                .insert(level.opened_at, simple.clone());
        }
        if level.has_moved {
            if level.ends_with == Some(ENDS_A_LOOP) {
                self.loops_that_move.insert(level.opened_at);
            }
            self.level().moves(
                level.may_be_skipped
                    || level.is_in_doubt_after_the_chain
                    || !step.can_move_the_shell,
            );
        }
        Some(level.opened_at)
    }
}

fn names_a_whole_path(ran: &Ran) -> bool {
    ran.directory_named()
        .map_or(ran.program == MOVES_THE_SHELL[0], |folder| {
            folder.starts_with(['/', '~'])
        })
}

impl Simple {
    fn words_that_steer(&self) -> Vec<&str> {
        let is_plain = |word: &&Word| !word.quoted && !word.is_data;
        let mut steer = Vec::new();
        for word in self.words.iter().take_while(is_plain) {
            steer.push(word.text.as_str());
            let ends_a_block = BLOCKS.iter().any(|(_, ends_with)| *ends_with == word.text);
            if !is_keyword(word) && !ends_a_block {
                break;
            }
        }
        steer
    }

    fn moves_the_shell(&self) -> Option<Ran> {
        let names_it = |word: &Word| {
            MOVES_THE_SHELL
                .iter()
                .any(|program| word.text.ends_with(program))
        };
        self.words
            .iter()
            .any(names_it)
            .then(|| Scope::default().ran(self))
            .flatten()
            .filter(|ran| MOVES_THE_SHELL.contains(&ran.program.as_str()))
    }
}
