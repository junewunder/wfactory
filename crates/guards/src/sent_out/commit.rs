use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use wf::report::shell::git::{Does, with_home};

use super::added_lines::{AS_THIS_READS_IT, AddedLines};
use super::before::At;
use super::flags::{Flags, Read};
use super::tree::{
    Content, Covers, Tree, change_of, changed_names, or_nothing, parents_of, tracked_names,
};
use super::{Moment, Place, Sending, Text};
use crate::git::{Git, HowFar, what_git_would_do};
use crate::git_words::subcommand;

const COMMITS: Flags = Flags {
    text: &["-m", "--message", "--trailer"],
    file: &["-F", "--file"],
    other_with_a_value: &[
        "-t",
        "-U",
        "--template",
        "--author",
        "--date",
        "--cleanup",
        "--pathspec-from-file",
        "--unified",
        "--inter-hunk-context",
        "-C",
        "-c",
        "--reuse-message",
        "--reedit-message",
        "--fixup",
        "--squash",
    ],
};
const TAKES_A_MESSAGE: Flags = Flags {
    text: &[
        "-C",
        "-c",
        "--reuse-message",
        "--reedit-message",
        "--fixup",
        "--squash",
    ],
    file: &[],
    other_with_a_value: &[
        "-m",
        "--message",
        "--trailer",
        "-F",
        "--file",
        "-t",
        "-U",
        "--template",
        "--author",
        "--date",
        "--cleanup",
        "--pathspec-from-file",
        "--unified",
        "--inter-hunk-context",
    ],
};
const PICKS_LINES: [&str; 3] = ["-p", "--patch", "--interactive"];
const INDEX_ENV: &str = "GIT_INDEX_FILE";
const WHOLE_MESSAGE: &str = "--format=%B";
const FIRST_LINE: &str = "--format=%s";

impl Sending<'_> {
    pub(super) fn git(
        &mut self,
        nth: usize,
        folder: &Path,
        trees: &mut BTreeMap<PathBuf, Tree>,
    ) -> anyhow::Result<()> {
        let found = &self.call.ran[nth];
        let words = with_home(&found.ran.args, std::env::home_dir().as_deref());
        let Some((name, args)) = subcommand(&words) else {
            return Ok(());
        };
        let Some(call) = what_git_would_do(&found.ran, folder)? else {
            return Ok(());
        };
        let Some(checkout) = call.checkout else {
            self.leaves_out("the repository it acts in is not known");
            return Ok(());
        };
        let found_in = folder.to_owned();
        let before = &words[..words.len() - args.len()];
        let folder = before
            .windows(2)
            .filter(|pair| pair[0] == "-C")
            .fold(folder.to_owned(), |folder, pair| folder.join(&pair[1]));
        let top = checkout.work_tree.unwrap_or(checkout.git_dir);
        if !trees.contains_key(&top) {
            trees.insert(top.clone(), Tree::at(top.clone())?);
        }
        let Some(tree) = trees.get_mut(&top) else {
            return Ok(());
        };
        let at = At {
            nth,
            found,
            folder: &folder,
            name,
            args,
        };
        match (self.call.moment, name) {
            (Moment::AfterItCommitted, _) => self.committed(&call.does, &found_in, tree),
            (Moment::AfterItSent, _) => {
                self.pushed(&call.does, tree)?;
                self.push(&at, call.does, tree)
            }
            (Moment::BeforeItRuns, "push") => self.push(&at, call.does, tree),
            (Moment::BeforeItRuns, "commit") => self.commit(&at, call.does, tree),
            (Moment::BeforeItRuns, _) => self.follows(&at, call.does, tree),
        }
    }

    fn commit(&mut self, at: &At<'_>, does: Does, tree: &mut Tree) -> anyhow::Result<()> {
        match does {
            Does::OnlyReads => return Ok(()),
            Does::Acts(_) => {}
            _ => self.leaves_out("which files it commits is known only when it runs"),
        }
        let read = COMMITS.read(at.args);
        if read.has(&PICKS_LINES) {
            self.leaves_out("which lines it commits is known only when it runs");
        }
        for why in &tree.now.unread {
            self.leaves_out(why);
        }
        if tree.restores_a_stash {
            self.leaves_out("the changes restored from the stash were not read. Run git commit in a separate call to check them");
        }
        self.tells_the_branch(tree);
        let amends = read.has(&["--amend"]);
        self.tells_the_message(at, &read, amends, tree)?;
        let amended = if amends { self.amends(tree)? } else { None };
        if let Some(merging) = tree.merging.take().filter(|_| !amends) {
            tree.now.on.push(merging.clone());
            tree.bases.push(merging);
        }
        for change in std::mem::take(&mut tree.brings) {
            let to = Content::Commit(change.to);
            self.added(&tree.top, &change.from, &to, None, &|_| true)?;
        }
        self.tells_what_it_takes_in(at, &read, amended, tree)?;
        tree.now.tip = None;
        Ok(())
    }

    fn amends(&mut self, tree: &mut Tree) -> anyhow::Result<Option<String>> {
        let Some(tip) = tree.now.tip.take() else {
            for picked in &tree.now.picked {
                tree.brings.push(change_of(&tree.top, picked, None)?);
            }
            tree.brings.extend(tree.now.made_of.iter().cloned());
            return Ok(None);
        };
        let parents = parents_of(&tree.top, &tip)?;
        if tree.is_based_on_now() {
            tree.bases = or_nothing(&tree.top, parents.clone())?;
        } else {
            tree.brings.push(change_of(&tree.top, &tip, None)?);
        }
        tree.now.on = parents;
        Ok(Some(tip))
    }

    fn tells_the_message(
        &mut self,
        at: &At<'_>,
        read: &Read,
        amends: bool,
        tree: &Tree,
    ) -> anyhow::Result<()> {
        for (_, text) in &read.texts {
            self.tells_a_word(&Place::MessageOfACommit(None), text, at.folder);
        }
        for file in &read.files {
            self.tells_a_file_or_the_input(file, at.found, at.folder);
        }
        let taken = TAKES_A_MESSAGE.read(at.args).texts;
        for (flag, named) in &taken {
            let whole = named
                .strip_prefix("amend:")
                .or_else(|| named.strip_prefix("reword:"));
            let is_whole = whole.is_some() || !matches!(*flag, "--fixup" | "--squash");
            let format = if is_whole { WHOLE_MESSAGE } else { FIRST_LINE };
            match tree.stand_of(whole.unwrap_or(named))? {
                Some(stand) => {
                    if let Some(commit) = &stand.tip {
                        self.tells_the_message_of(&tree.top, commit, format)?;
                    }
                }
                None => self.leaves_out("the message it takes is known only when it runs"),
            }
        }
        let gives_one = !taken.is_empty()
            || !read.files.is_empty()
            || read.texts.iter().any(|(flag, _)| *flag != "--trailer");
        if let Some(tip) = tree.now.tip.as_ref().filter(|_| amends && !gives_one) {
            self.tells_the_message_of(&tree.top, tip, WHOLE_MESSAGE)?;
        }
        Ok(())
    }

    fn tells_the_message_of(
        &mut self,
        top: &Path,
        commit: &str,
        format: &str,
    ) -> anyhow::Result<()> {
        let asked = [
            "log",
            "--max-count=1",
            "--no-show-signature",
            "--no-notes",
            "--no-patch",
            format,
            commit,
        ];
        let message = Git::new(top, &asked).bytes()?;
        self.tells(
            &Place::MessageOfACommit(Some(commit.to_owned())),
            &String::from_utf8_lossy(&message),
        );
        Ok(())
    }

    fn tells_what_it_takes_in(
        &mut self,
        at: &At<'_>,
        read: &Read,
        amended: Option<String>,
        tree: &mut Tree,
    ) -> anyhow::Result<()> {
        let names_files = !read.operands.is_empty();
        let includes = read.has(&["-i", "--include"]);
        let takes_every_change = !names_files && read.has(&["-a", "--all"]);
        let covers = Covers::of(at.folder, &read.operands);
        let named = if names_files {
            changed_names(at.folder, &[tree.base()], &read.operands)?
        } else {
            BTreeSet::new()
        };
        let kept = amended.map_or(Content::Nowhere, Content::Commit);
        let taken = |file: &Path| -> &Content {
            if takes_every_change || named.contains(file) {
                tree.taken_with_every_change(file)
            } else if !names_files || includes {
                tree.in_the_index(file)
            } else {
                &kept
            }
        };
        let mut contents = tree.contents(takes_every_change || names_files);
        if names_files && kept != Content::Nowhere {
            contents.insert(kept.clone());
        }
        for content in contents {
            self.added(&tree.top, &tree.bases, &content, None, &|file| {
                *taken(file) == content
            })?;
        }
        for file in &tree.untracked {
            let whole = tree.top.join(file);
            if names_files && !includes && !covers.maybe(&whole) {
                continue;
            }
            if self.time_is_up() {
                self.leaves_out("the time was up before every new file was read");
                break;
            }
            let place = Place::File {
                path: file.clone(),
                commit: None,
            };
            if whole.is_symlink() {
                self.tells_where_it_points(&whole, &place);
            } else {
                self.tells_a_file(&whole, place);
            }
        }
        let is_named = |file: &Path| covers.maybe(file);
        let takes = Takes {
            only: (names_files && !includes).then_some(&is_named),
            every_change: takes_every_change || names_files,
        };
        self.tells_what_is_written_and_taken_in(tree, &takes)?;
        if takes_every_change {
            tree.has_taken_every_change();
        } else {
            tree.has_taken(&named);
        }
        Ok(())
    }

    fn tells_where_it_points(&mut self, link: &Path, place: &Place) {
        match std::fs::read_link(link) {
            Ok(target) => self.tells(place, &target.to_string_lossy()),
            Err(_) => self.leaves_out(&format!("where {place} points cannot be read")),
        }
    }

    fn tells_what_is_written_and_taken_in(
        &mut self,
        tree: &Tree,
        takes: &Takes<'_>,
    ) -> anyhow::Result<()> {
        for file in &self.call.written_and_linked() {
            let Ok(inside) = file.strip_prefix(&tree.top) else {
                continue;
            };
            let is_named = takes.only.map(|is_named| is_named(file));
            if is_named == Some(false) {
                continue;
            }
            let is_let_go =
                tree.let_go.contains(inside) || *tree.in_the_index(inside) == Content::Nowhere;
            let literally = [format!(":(literal){}", inside.display())];
            let is_tracked = !is_let_go && !tracked_names(&tree.top, &literally)?.is_empty();
            let mut is_taken = takes.every_change && is_tracked;
            for added in &tree.adds {
                let is_covered = added
                    .covers
                    .as_ref()
                    .is_none_or(|covers| covers.maybe(file));
                is_taken |= is_covered
                    && (is_tracked
                        || (!added.only_tracked && (added.forced || !is_ignored(tree, file)?)));
            }
            if is_taken {
                (self.take)(Text::only_the_path(inside.to_path_buf(), None));
                self.tells_the_call(Some(file));
            }
        }
        Ok(())
    }

    fn git_reading<'t>(&self, top: &'t Path, args: &[&str], content: &Content) -> Git<'t> {
        let git = Git::new(top, args);
        match &self.call.index {
            Some(index) if *content == Content::Index => git.env(INDEX_ENV, index),
            _ => git,
        }
    }

    pub(super) fn added(
        &mut self,
        top: &Path,
        bases: &[String],
        content: &Content,
        commit: Option<&str>,
        is_wanted: &dyn Fn(&Path) -> bool,
    ) -> anyhow::Result<()> {
        let Some((base, others)) = bases.split_first() else {
            return Ok(());
        };
        if matches!(content, Content::Commit(to) if others.is_empty() && to == base) {
            return Ok(());
        }
        let mut new_to_each: Vec<BTreeMap<PathBuf, BTreeSet<usize>>> = Vec::new();
        for other in others {
            let mut new: BTreeMap<PathBuf, BTreeSet<usize>> = BTreeMap::new();
            let mut take = |text: Text| {
                if let Place::File { path, .. } = text.place {
                    let lines = text.text.lines().count();
                    new.entry(path)
                        .or_default()
                        .extend(text.first_line..text.first_line + lines);
                }
            };
            let stops_by = self.call.stops_by;
            let args = diff(other, content);
            let mut lines = AddedLines::of(&mut take, is_wanted, &|_| true);
            let how_far = self
                .git_reading(top, &args, content)
                .each_line(stops_by, |line| lines.line(line))?;
            lines.tell();
            if how_far == HowFar::UntilTheTimeWasUp {
                self.leaves_out("the time was up before every changed file was read");
                return Ok(());
            }
            new_to_each.push(new);
        }
        let args = diff(base, content);
        let git = self.git_reading(top, &args, content);
        let tell = &mut *self.take;
        let mut take = |text: Text| {
            let Place::File { path, .. } = &text.place else {
                return;
            };
            let Some(new): Option<Vec<_>> = new_to_each.iter().map(|new| new.get(path)).collect()
            else {
                return;
            };
            if new.is_empty() || text.text.is_empty() {
                tell(text);
                return;
            }
            let mut some = String::new();
            let mut first_line = text.first_line;
            for (nth, line) in (text.first_line..).zip(text.text.split_inclusive('\n')) {
                if new.iter().all(|new| new.contains(&nth)) {
                    if some.is_empty() {
                        first_line = nth;
                    }
                    some.push_str(line);
                } else if !some.is_empty() {
                    tell(Text {
                        place: text.place.clone(),
                        first_line,
                        text: std::mem::take(&mut some),
                        is_only_its_path: false,
                    });
                }
            }
            if !some.is_empty() {
                tell(Text {
                    place: text.place,
                    first_line,
                    text: some,
                    is_only_its_path: false,
                });
            }
        };
        let mut lines = AddedLines::of(&mut take, is_wanted, &|_| true).in_commit(commit);
        let how_far = git.each_line(self.call.stops_by, |line| lines.line(line))?;
        lines.tell();
        if how_far == HowFar::UntilTheTimeWasUp {
            self.leaves_out("the time was up before every changed file was read");
        }
        Ok(())
    }
}

struct Takes<'a> {
    only: Option<&'a dyn Fn(&Path) -> bool>,
    every_change: bool,
}

fn is_ignored(tree: &Tree, file: &Path) -> anyhow::Result<bool> {
    Ok(Git::new(&tree.top, &["check-ignore", "--quiet"])
        .path(file)
        .bytes_or_none_at_exit_1()?
        .is_some())
}

fn diff<'a>(base: &'a str, content: &'a Content) -> Vec<&'a str> {
    let mut args = vec!["-c", "core.quotePath=false", "diff"];
    args.extend(AS_THIS_READS_IT);
    match content {
        Content::Index => args.extend(["--cached", base]),
        Content::Commit(commit) => args.extend([base, commit]),
        Content::WorkTree | Content::Nowhere => args.push(base),
    }
    args.push("--");
    args
}
