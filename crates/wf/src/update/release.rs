use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use harness_file::{FILE, RenamedKey};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::changes::Change;
use crate::cli::{ANSWER_UPDATE, AnswerUpdateAsked, Global, UpdateArgs, change_note_in, schema_in};
use crate::commands::DATABASE_FILE;
use crate::install::{PINNED_LAUNCHER, Pinned, rewrite};
use crate::output::{Output, Render};
use crate::script_tools::LeftOut;

const CHECKSUMS: &str = "SHA256SUMS";
const FETCH_LIMIT: Duration = Duration::from_secs(600);
const ANSWER_LIMIT: Duration = Duration::from_secs(60);
const SAYS_ITS_VERSION_OUTSIDE_THE_CHECKOUT: &str = "cd \"$1\" && exec \"$2\" --version";
const PRINTS_A_URL: &str = "if command -v curl >/dev/null 2>&1; then exec curl -fsSL \"$1\"; elif command -v wget >/dev/null 2>&1; then exec wget -q -O - \"$1\"; fi; echo 'install curl or wget' >&2; exit 1";

#[derive(Debug, Serialize, Deserialize)]
struct Key {
    from: String,
    to: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Rewritten {
    text: String,
    renamed: Vec<Key>,
}

#[derive(Debug, Serialize, Deserialize)]
struct NotServed {
    what: String,
    why: String,
}

impl NotServed {
    fn of(left_out: &LeftOut) -> NotServed {
        NotServed {
            what: match &left_out.tool {
                Some(tool) => format!("the tool {tool}"),
                None => format!("the tools of {}", left_out.file.display()),
            },
            why: left_out.to_string(),
        }
    }

    fn all_in(text: &str, file: &Path) -> Result<Vec<NotServed>, String> {
        let left_out = crate::factory::tools_left_out_of_the_file(text, file)?;
        Ok(left_out.iter().map(NotServed::of).collect())
    }

    fn in_words(&self) -> String {
        format!("{}: {}\n", self.what, self.why)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ReleaseAnswer {
    notes: Vec<Change>,
    launcher: String,
    refused: Option<String>,
    not_served: Vec<NotServed>,
    rewritten: Option<Rewritten>,
}

impl ReleaseAnswer {
    pub(crate) fn to(asked: &AnswerUpdateAsked) -> anyhow::Result<ReleaseAnswer> {
        let mut changes = ReleaseAnswer {
            notes: crate::changes::all_after(asked.after),
            launcher: Pinned::from_checksums(&read(&asked.checksums)?)?
                .released_at(&asked.releases)
                .launcher(),
            refused: None,
            not_served: Vec::new(),
            rewritten: None,
        };
        if let Some(file) = &asked.harness_file {
            let text = read(file)?;
            let renamed = harness_file::with_newest_keys(&text);
            let newest = renamed.as_ref().map_or(&text, |renamed| &renamed.text);
            match NotServed::all_in(newest, file) {
                Ok(not_served) => changes.not_served = not_served,
                Err(why) => changes.refused = Some(why),
            }
            changes.rewritten = renamed.map(|renamed| Rewritten {
                text: renamed.text,
                renamed: renamed
                    .keys
                    .into_iter()
                    .map(|RenamedKey { from, to }| Key { from, to })
                    .collect(),
            });
        }
        Ok(changes)
    }
}

impl Render for ReleaseAnswer {
    fn human(&self) -> String {
        Change::all_in_words(&self.notes)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum PinStands {
    Newest,
    Behind,
    Ahead,
}

#[derive(Debug, Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
enum PinMove {
    Checked {
        pinned: String,
        newest: String,
        stands: PinStands,
    },
    NothingToMove {
        pinned: String,
        newest: String,
    },
    Moved {
        from: String,
        to: String,
        systems: Vec<String>,
        notes: Vec<Change>,
        renamed: Vec<Key>,
        written: Vec<PathBuf>,
        not_served: Vec<NotServed>,
    },
    WouldLoseTools {
        from: String,
        to: String,
        notes: Vec<Change>,
        lost: Vec<NotServed>,
    },
    Refused {
        from: String,
        to: String,
        notes: Vec<Change>,
        why: String,
    },
}

impl Render for PinMove {
    fn human(&self) -> String {
        match self {
            PinMove::Checked {
                pinned,
                newest,
                stands,
            } => match stands {
                PinStands::Newest => format!("the pinned wf {pinned} is the newest"),
                PinStands::Behind => format!(
                    "wf {newest} is newer than the pinned wf {pinned}: update moves this repository to it"
                ),
                PinStands::Ahead => {
                    format!("the pinned wf {pinned} is newer than the newest release, {newest}")
                }
            },
            PinMove::NothingToMove { pinned, newest } if pinned == newest => {
                format!("{PINNED_LAUNCHER} already pins wf {pinned}: nothing changed")
            }
            PinMove::NothingToMove { pinned, newest } => format!(
                "{PINNED_LAUNCHER} pins wf {pinned}, which is newer than the newest release, {newest}: nothing changed. --to {newest} goes back to it"
            ),
            PinMove::Moved {
                from,
                to,
                systems,
                notes,
                renamed,
                written,
                not_served,
            } => {
                let mut text = notes_in_words(from, to, notes);
                for Key { from, to } in renamed {
                    text.push_str(&format!("renamed {from} to {to} in {FILE}\n"));
                }
                for path in written {
                    text.push_str(&format!("wrote {}\n", path.display()));
                }
                if !not_served.is_empty() {
                    text.push_str(&format!(
                        "still left out with wf {to}, as before the move:\n"
                    ));
                    text.extend(not_served.iter().map(NotServed::in_words));
                }
                text + &format!(
                    "{PINNED_LAUNCHER} pinned wf {from} and now pins wf {to} for {}. No check was run and nothing was committed: look at the diff and commit it\n",
                    systems.join(", ")
                )
            }
            PinMove::WouldLoseTools {
                from,
                to,
                notes,
                lost,
            } => {
                let lost: String = lost.iter().map(NotServed::in_words).collect();
                notes_in_words(from, to, notes)
                    + &format!(
                        "wf {to} would leave out tools that sessions have now, so nothing was written and {PINNED_LAUNCHER} still pins wf {from}. Mend each of these or take it out, then run update again:\n{lost}"
                    )
            }
            PinMove::Refused {
                from,
                to,
                notes,
                why,
            } => {
                notes_in_words(from, to, notes)
                    + &format!(
                        "wf {to} cannot use this repository's {FILE}, so nothing was written and {PINNED_LAUNCHER} still pins wf {from}. Mend this, then run update again:\n{why}\n"
                    )
            }
        }
    }
}

fn notes_in_words(from: &str, to: &str, notes: &[Change]) -> String {
    if notes.is_empty() {
        format!("wf {to} has no change notes after those of wf {from}\n\n")
    } else {
        Change::all_in_words(notes) + "\n"
    }
}

struct Release {
    listed: String,
    pinned: Pinned,
}

impl Release {
    fn asked(releases: &str, named: Option<&str>) -> anyhow::Result<Release> {
        let named = named
            .map(|named| {
                let version = named.strip_prefix('v').unwrap_or(named);
                parsed(version)?;
                anyhow::Ok(version)
            })
            .transpose()?;
        let url = match named {
            Some(version) => format!("{releases}/v{version}/{CHECKSUMS}"),
            None => {
                let page = releases.strip_suffix("/download").with_context(|| {
                    format!(
                        "{PINNED_LAUNCHER} fetches from {releases}, which does not end in /download, so the newest release there cannot be found: name one with --to VERSION"
                    )
                })?;
                format!("{page}/latest/download/{CHECKSUMS}")
            }
        };
        let listed = printed(
            Path::new("sh"),
            &["-c", PRINTS_A_URL, "sh", &url].map(OsString::from),
            FETCH_LIMIT,
        )
        .with_context(|| format!("cannot fetch {url}, so nothing was written"))?;
        let pinned = Pinned::from_checksums(&listed)
            .with_context(|| format!("{url} pins nothing"))?
            .released_at(releases);
        if let Some(version) = named {
            ensure!(
                pinned.version() == version,
                "{url} lists the archives of wf {}: nothing was written",
                pinned.version()
            );
        }
        Ok(Release { listed, pinned })
    }

    fn refuse_to_drop_a_system_of(&self, before: &Pinned) -> anyhow::Result<()> {
        let version = self.pinned.version();
        let has = self.pinned.systems();
        let mut dropped = before.systems();
        dropped.retain(|system| !has.contains(system));
        ensure!(
            dropped.is_empty(),
            "wf {version} is not released for {}, which {PINNED_LAUNCHER} has a checksum for, so whoever works there would have no wf: nothing was written. To pin it all the same, give its {CHECKSUMS} to write-launcher",
            dropped.join(", ")
        );
        Ok(())
    }
}

fn parsed(version: &str) -> anyhow::Result<Version> {
    Version::parse(version)
        .with_context(|| format!("{version:?} is no version of wf, such as 0.3.0"))
}

fn printed(program: &Path, args: &[OsString], limit: Duration) -> anyhow::Result<String> {
    let ran = os::run(program, args, limit).map_err(|error| anyhow::anyhow!(error.why()))?;
    if !ran.succeeded() {
        bail!("{}", ran.stderr.trim());
    }
    Ok(ran.stdout)
}

struct Fetched {
    program: PathBuf,
    version_line: String,
}

impl Fetched {
    fn of(pinned: &Pinned, folder: &Path) -> anyhow::Result<Fetched> {
        let version = pinned.version();
        let script = folder.join(format!("get-{version}.sh"));
        std::fs::write(&script, pinned.launcher())
            .with_context(|| format!("cannot write {}", script.display()))?;
        let said = printed(
            Path::new("sh"),
            &[script.into_os_string(), OsString::from("get")],
            FETCH_LIMIT,
        )
        .with_context(|| format!("cannot fetch wf {version}, so nothing was written"))?;
        let program = said
            .trim_end()
            .strip_prefix(&format!("wf {version} is at "))
            .map(PathBuf::from)
            .with_context(|| format!("the launcher of wf {version} printed {said:?}"))?;
        let version_line = printed(
            Path::new("sh"),
            &[
                OsString::from("-c"),
                OsString::from(SAYS_ITS_VERSION_OUTSIDE_THE_CHECKOUT),
                OsString::from("sh"),
                folder.as_os_str().to_owned(),
                program.as_os_str().to_owned(),
            ],
            ANSWER_LIMIT,
        )
        .with_context(|| format!("wf {version} does not say its version"))?;
        Ok(Fetched {
            program,
            version_line,
        })
    }

    fn change_note(&self) -> anyhow::Result<u32> {
        change_note_in(&self.version_line)
            .with_context(|| format!("no change note is named in {:?}", self.version_line))
    }

    fn refuse_what_needs_a_newer(&self, state_dir: &Path, version: &str) -> anyhow::Result<()> {
        let database = state_dir.join(DATABASE_FILE);
        if !database.try_exists()? {
            return Ok(());
        }
        let needs = store::identify(&database)?.schema.abs();
        let reads = schema_in(&self.version_line)
            .with_context(|| format!("no store schema is named in {:?}", self.version_line))?;
        ensure!(
            needs <= reads,
            "this repository's state in {} is at store schema {needs}, since a newer wf has opened it, and wf {version} opens none after {reads}. No state goes back to an older schema, so nothing was written: stay at a wf that opens schema {needs}",
            state_dir.display()
        );
        Ok(())
    }

    fn answers(
        &self,
        after: u32,
        release: &Release,
        harness_file: Option<&Path>,
        folder: &Path,
    ) -> anyhow::Result<ReleaseAnswer> {
        let checksums = folder.join(CHECKSUMS);
        std::fs::write(&checksums, &release.listed)
            .with_context(|| format!("cannot write {}", checksums.display()))?;
        let mut args: Vec<OsString> = [
            ANSWER_UPDATE,
            "--after",
            &after.to_string(),
            "--releases",
            release.pinned.releases(),
            "--checksums",
        ]
        .map(OsString::from)
        .to_vec();
        args.push(checksums.into_os_string());
        if let Some(file) = harness_file {
            args.push(OsString::from("--harness-file"));
            args.push(file.as_os_str().to_owned());
        }
        let version = release.pinned.version();
        let said = printed(&self.program, &args, ANSWER_LIMIT).with_context(|| {
            format!("wf {version} does not say what changes with it, so nothing was written")
        })?;
        serde_json::from_str(&said)
            .with_context(|| format!("wf {version} gave an answer this wf cannot read"))
    }
}

pub(crate) fn moves_the_pin(args: &UpdateArgs, global: &Global) -> anyhow::Result<ExitCode> {
    let moved = pin_move(args, global)?;
    Output::of(global.json).show(&moved)?;
    Ok(match moved {
        PinMove::Refused { .. } | PinMove::WouldLoseTools { .. } => ExitCode::FAILURE,
        _ => ExitCode::SUCCESS,
    })
}

fn pin_move(args: &UpdateArgs, global: &Global) -> anyhow::Result<PinMove> {
    ensure!(
        !args.queue,
        "--queue makes a unit of what a newer wf breaks, and units need a factory in a Rust crate: leave it out"
    );
    let top = crate::logging::git_toplevel().context(
        "update rewrites the wf.sh of the checkout it runs in, and this directory is not in one",
    )?;
    let launcher = top.join(PINNED_LAUNCHER);
    ensure!(
        launcher.try_exists()?,
        "there is no {}, so this repository pins no wf that update could move: write one with write-launcher {CHECKSUMS}. For a wf that setup --private pinned, run setup --private --checksums {CHECKSUMS} again",
        launcher.display()
    );
    let before = Pinned::from_launcher(&read(&launcher)?)
        .with_context(|| format!("cannot tell which wf {} pins", launcher.display()))?;
    let release = Release::asked(before.releases(), args.to.as_deref())?;
    let (from, to) = (
        before.version().to_owned(),
        release.pinned.version().to_owned(),
    );
    let stands = match parsed(&from)?.cmp(&parsed(&to)?) {
        std::cmp::Ordering::Less => PinStands::Behind,
        std::cmp::Ordering::Equal => PinStands::Newest,
        std::cmp::Ordering::Greater => PinStands::Ahead,
    };
    if args.check {
        return Ok(PinMove::Checked {
            pinned: from,
            newest: to,
            stands,
        });
    }
    if stands == PinStands::Newest || (stands == PinStands::Ahead && args.to.is_none()) {
        return Ok(PinMove::NothingToMove {
            pinned: from,
            newest: to,
        });
    }
    release.refuse_to_drop_a_system_of(&before)?;
    let folder = tempfile::tempdir().context("cannot make a folder for the new wf's files")?;
    let next = Fetched::of(&release.pinned, folder.path())?;
    let state_dir = crate::logging::state_dir(global.state_dir.as_deref())?;
    next.refuse_what_needs_a_newer(&state_dir, &to)?;
    let after = Fetched::of(&before, folder.path())?.change_note()?;
    let file = top.join(FILE);
    let held = file.try_exists()?.then(|| read(&file)).transpose()?;
    let changes = next.answers(
        after,
        &release,
        held.as_ref().map(|_| file.as_path()),
        folder.path(),
    )?;
    if let Some(why) = changes.refused {
        return Ok(PinMove::Refused {
            from,
            to,
            notes: changes.notes,
            why,
        });
    }
    let left_out_now = held
        .as_ref()
        .and_then(|held| NotServed::all_in(held, &file).ok())
        .unwrap_or_default();
    let (not_served, lost): (Vec<NotServed>, Vec<NotServed>) = changes
        .not_served
        .into_iter()
        .partition(|next| left_out_now.iter().any(|now| now.what == next.what));
    if !lost.is_empty() {
        return Ok(PinMove::WouldLoseTools {
            from,
            to,
            notes: changes.notes,
            lost,
        });
    }
    let mut written = Vec::new();
    let mut renamed = Vec::new();
    if let Some(rewritten) = changes.rewritten {
        rewrite(&file, &rewritten.text, false)?;
        renamed = rewritten.renamed;
        written.push(file.clone());
    }
    if let Err(error) = rewrite(&launcher, &changes.launcher, true) {
        if let Some(held) = held.filter(|_| !written.is_empty()) {
            rewrite(&file, &held, false)?;
        }
        return Err(error);
    }
    written.push(launcher);
    Ok(PinMove::Moved {
        from,
        to,
        systems: release.pinned.systems(),
        notes: changes.notes,
        renamed,
        written,
        not_served,
    })
}

fn read(file: &Path) -> anyhow::Result<String> {
    std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))
}
