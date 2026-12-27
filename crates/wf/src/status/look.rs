use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use jiff::Timestamp;

use super::outside::{NotRead, Outside};
use super::queue::{LISTING_KEPT_FOR_STATUS, Listed, QueueSeen};

const LISTINGS_FILE: &str = "status-listings.json";

enum Told {
    Checkout(Option<PathBuf>),
    Repositories(Vec<Result<String, String>>),
    Listing(usize, Result<Listed, String>),
}

pub struct Look {
    told: Receiver<Told>,
    viewer: Option<Receiver<String>>,
    queues: Vec<lane::IssueQueue>,
    began: Instant,
    limit: Duration,
    checkout: Option<Option<PathBuf>>,
    mine: bool,
}

fn looks(
    queues: &[lane::IssueQueue],
    gh: &lane::Gh,
    mine: bool,
    tell: &Sender<Told>,
    viewer: Sender<String>,
) {
    let git = tracing::info_span!(parent: None, "status.part", part = "git").entered();
    let checkout = crate::logging::git_toplevel();
    let _ = tell.send(Told::Checkout(checkout.clone()));
    let Some(root) = checkout.filter(|_| !queues.is_empty()) else {
        return;
    };
    let repositories: Vec<Result<String, String>> = queues
        .iter()
        .map(|queue| (queue.repository)(&root))
        .collect();
    let _ = tell.send(Told::Repositories(repositories.clone()));
    drop(git);
    std::thread::scope(|scope| {
        if gh.respect_assignees {
            let root = &root;
            scope.spawn(move || {
                if let Ok(login) = gh.impatient().signed_in_login(root) {
                    let _ = viewer.send(login);
                }
            });
        }
        for (at, (queue, repo)) in queues.iter().zip(repositories).enumerate() {
            let Ok(repo) = repo else {
                continue;
            };
            let root = &root;
            scope.spawn(move || {
                let github =
                    tracing::info_span!(parent: None, "status.part", part = "github", repo);
                let _entered = github.enter();
                let issues = lane::Issues::new(gh, root, &repo);
                let listing = if mine {
                    queue
                        .listed_for_operator(&issues, LISTING_KEPT_FOR_STATUS)
                        .map(|(listing, others)| (listing, Some(others)))
                        .map_err(|error| error.to_string())
                } else {
                    queue
                        .listed_to_show(&issues, LISTING_KEPT_FOR_STATUS)
                        .map(|listing| (listing, None))
                        .map_err(|error| error.to_string())
                }
                .map(|(listing, approved_by_others)| Listed {
                    repo,
                    label: queue.label.to_owned(),
                    kind: queue.kind.to_owned(),
                    listing,
                    approved_by_others,
                });
                let _ = tell.send(Told::Listing(at, listing));
            });
        }
    });
}

impl Look {
    pub fn begin(
        queues: impl Iterator<Item = lane::IssueQueue>,
        gh: lane::Gh,
        mine: bool,
        began: Instant,
        limit: Duration,
    ) -> Look {
        let mut once: Vec<lane::IssueQueue> = Vec::new();
        for queue in queues {
            if !once.iter().any(|other| {
                std::ptr::fn_addr_eq(other.repository, queue.repository)
                    && (other.label, other.kind) == (queue.label, queue.kind)
            }) {
                once.push(queue);
            }
        }
        let (tell, told) = mpsc::channel();
        let (login, viewer) = mpsc::channel();
        let viewer = gh.respect_assignees.then_some(viewer);
        let queues = once.clone();
        std::thread::spawn(move || looks(&once, &gh, mine, &tell, login));
        Look {
            told,
            viewer,
            queues,
            began,
            limit,
            checkout: None,
            mine,
        }
    }

    fn next(&self) -> Option<Told> {
        let left = self.limit.saturating_sub(self.began.elapsed());
        self.told.recv_timeout(left).ok()
    }

    pub fn checkout(&mut self) -> Option<&Path> {
        if self.checkout.is_none()
            && let Some(Told::Checkout(checkout)) = self.next()
        {
            self.checkout = Some(checkout);
        }
        self.checkout.as_ref()?.as_deref()
    }

    pub fn listings(
        mut self,
        state_dir: &Path,
        now: Timestamp,
        seen: &mut QueueSeen,
    ) -> Vec<NotRead> {
        let not_read = self.read_listings(state_dir, now, seen);
        if let Some(viewer) = self.viewer {
            let left = self.limit.saturating_sub(self.began.elapsed());
            let login = viewer.recv_timeout(left).ok();
            seen.check_assignments(login.as_deref());
        }
        not_read
    }

    fn read_listings(
        &mut self,
        state_dir: &Path,
        now: Timestamp,
        seen: &mut QueueSeen,
    ) -> Vec<NotRead> {
        let in_a_checkout = self.checkout().is_some();
        let Some(_) = &self.checkout else {
            return self.instead_of_every(Outside::Git, state_dir, now, seen);
        };
        if self.queues.is_empty() {
            return Vec::new();
        }
        if !in_a_checkout {
            seen.unknown.push(String::from(
                "status runs outside the factory's checkout, so it cannot name the repository its issue lanes list",
            ));
            return Vec::new();
        }
        let Some(Told::Repositories(repositories)) = self.next() else {
            return self.instead_of_every(Outside::Git, state_dir, now, seen);
        };
        let mut read: Vec<Option<Result<Listed, String>>> =
            self.queues.iter().map(|_| None).collect();
        for _ in repositories.iter().filter(|repo| repo.is_ok()) {
            if let Some(Told::Listing(at, listing)) = self.next() {
                read[at] = Some(listing);
            }
        }
        let mut kept = Kept::read(state_dir);
        let mut not_read = Vec::new();
        for ((queue, repo), read) in self.queues.iter().zip(repositories).zip(read) {
            let repo = match repo {
                Ok(repo) => repo,
                Err(why) => {
                    seen.unknown.push(format!(
                        "cannot name the repository of the {} lanes: {why}",
                        queue.kind
                    ));
                    continue;
                }
            };
            let again = |listed: &Listed| listed.repo == repo && listed.is_of(queue);
            if seen.listed.iter().any(again) {
                continue;
            }
            let why = match read {
                Some(Ok(listed)) => {
                    kept.keep(&listed);
                    seen.listed.push(listed);
                    continue;
                }
                Some(Err(why)) => format!(
                    "cannot list the open issues labelled {} in {repo}: {why}",
                    queue.label
                ),
                None => Outside::Github.gave_no_answer(self.limit),
            };
            let last = kept.for_mode(self.mine).find(|listed| again(listed));
            not_read.push(instead(Outside::Github, why, last, now, seen));
        }
        kept.write(state_dir);
        not_read
    }

    fn instead_of_every(
        &self,
        part: Outside,
        state_dir: &Path,
        now: Timestamp,
        seen: &mut QueueSeen,
    ) -> Vec<NotRead> {
        let why = part.gave_no_answer(self.limit);
        let kept = Kept::read(state_dir);
        let not_read: Vec<NotRead> = self
            .queues
            .iter()
            .map(|queue| {
                let last = kept.for_mode(self.mine).find(|listed| listed.is_of(queue));
                instead(part, why.clone(), last, now, seen)
            })
            .collect();
        if not_read.is_empty() {
            return vec![NotRead::left_out(part, why)];
        }
        not_read
    }
}

fn instead(
    part: Outside,
    why: String,
    last: Option<&Listed>,
    now: Timestamp,
    seen: &mut QueueSeen,
) -> NotRead {
    let not_read = NotRead::left_out(part, why.clone());
    seen.unknown.push(why);
    match last {
        None => not_read.with_no_earlier_listing(),
        Some(listed) => {
            seen.from_earlier = true;
            seen.listed.push(listed.clone());
            not_read.shown_from(listed.listing.at, now)
        }
    }
}

struct Kept {
    listings: Vec<Listed>,
    changed: bool,
}

impl Kept {
    fn read(state_dir: &Path) -> Kept {
        let path = state_dir.join(LISTINGS_FILE);
        let listings: Vec<Listed> = match std::fs::read(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error.to_string()),
            Ok(text) => serde_json::from_slice(&text).map_err(|error| error.to_string()),
        }
        .unwrap_or_else(|why| {
            tracing::warn!(name: "status.listings_unread", path = %path.display(), why, "status.listings_unread");
            Vec::new()
        });
        Kept {
            listings,
            changed: false,
        }
    }

    fn for_mode(&self, mine: bool) -> impl Iterator<Item = &Listed> {
        self.listings
            .iter()
            .filter(move |listed| listed.approved_by_others.is_some() == mine)
    }

    fn keep(&mut self, new: &Listed) {
        if self.listings.contains(new) {
            return;
        }
        self.listings.retain(|old| {
            old.approved_by_others.is_some() != new.approved_by_others.is_some()
                || (&old.repo, &old.label, &old.kind) != (&new.repo, &new.label, &new.kind)
        });
        self.listings.push(new.clone());
        self.changed = true;
    }

    fn write(&self, state_dir: &Path) {
        if !self.changed {
            return;
        }
        let written = tempfile::NamedTempFile::new_in(state_dir).and_then(|file| {
            serde_json::to_writer(file.as_file(), &self.listings)?;
            file.persist(state_dir.join(LISTINGS_FILE))?;
            Ok(())
        });
        if let Err(error) = written {
            tracing::warn!(name: "status.listings_not_kept", why = %error, "status.listings_not_kept");
        }
    }
}
