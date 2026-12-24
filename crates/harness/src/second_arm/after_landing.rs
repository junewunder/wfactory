use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::process::Command;

use rusqlite::{Connection, named_params};
use tracker::PULL_REQUEST_STEP;
use wf::anyhow::{Context, Result, ensure};
use wf::{IssueRef, Timestamp, UnitId};

use crate::DEFECT;
use crate::issue_work::ASSIGNMENT;
use crate::second_arm::journal::Worked;

const REVERTS: &str = "This reverts commit ";

pub fn undone(conn: &Connection) -> Result<BTreeSet<UnitId>> {
    let landed: BTreeSet<UnitId> = tracker::landed_since(conn, Timestamp::MIN)?
        .into_iter()
        .map(|landed| landed.unit)
        .collect();
    Ok(tracker::newest_undo_of_each(conn)?
        .into_iter()
        .filter(|(_, undo)| landed.contains(undo))
        .map(|(undone, _)| undone)
        .collect())
}

pub fn reverted(root: &Path, worked: &[Worked]) -> Result<BTreeSet<UnitId>> {
    let repo = lane::Repo::new(root);
    let branch = format!("refs/remotes/{}/{}", repo.remote, repo.branch);
    let reverts = reverts(&git(
        root,
        &[
            "log",
            "--no-show-signature",
            "--fixed-strings",
            &format!("--grep={REVERTS}"),
            "--format=%H%n%B",
            &branch,
        ],
    )?);
    let mut reverted = BTreeSet::new();
    if reverts.is_empty() {
        return Ok(reverted);
    }
    for unit in worked {
        let Some(landed) = &unit.landed_as else {
            continue;
        };
        let brought = git(root, &["rev-list", landed, &format!("^{landed}^1")])?;
        let brought: BTreeSet<&str> = brought.lines().collect();
        let undone_from_outside = reverts.iter().any(|(revert, commits)| {
            !brought.contains(revert.as_str())
                && commits
                    .iter()
                    .any(|commit| brought.contains(commit.as_str()))
        });
        if undone_from_outside {
            reverted.insert(unit.unit);
        }
    }
    Ok(reverted)
}

fn reverts(log: &str) -> BTreeMap<String, BTreeSet<String>> {
    let is_commit =
        |word: &str| word.len() >= 40 && word.chars().all(|digit| digit.is_ascii_hexdigit());
    let mut reverts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut revert = None;
    for line in log.lines() {
        if is_commit(line) {
            revert = Some(line);
        } else if let Some(named) = line.strip_prefix(REVERTS)
            && let Some(commit) = named.split(|end: char| !end.is_ascii_hexdigit()).next()
            && is_commit(commit)
            && let Some(revert) = revert
        {
            reverts
                .entry(revert.to_owned())
                .or_default()
                .insert(commit.to_owned());
        }
    }
    reverts
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let ran = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .with_context(|| format!("cannot run git in {}", root.display()))?;
    ensure!(
        ran.status.success(),
        "git {} in {} failed: {}",
        args.join(" "),
        root.display(),
        String::from_utf8_lossy(&ran.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&ran.stdout).into_owned())
}

struct DefectFixed {
    unit: UnitId,
    landed_at: i64,
    names: BTreeSet<(String, u64)>,
}

pub fn fixed_later(conn: &Connection, worked: &[Worked]) -> Result<BTreeSet<UnitId>> {
    let fixes = defects_fixed(conn)?;
    let pull_requests = pull_requests(conn)?;
    let mut fixed = BTreeSet::new();
    for unit in worked {
        let Some(landed_at) = unit.landed_at() else {
            continue;
        };
        let Some(at) = issue_of(conn, unit.unit)? else {
            continue;
        };
        let known_by: Vec<(String, u64)> = std::iter::once(at.number)
            .chain(pull_requests.get(&unit.unit).into_iter().flatten().copied())
            .map(|number| (at.repo.clone(), number))
            .collect();
        let is_named = fixes.iter().any(|fix| {
            fix.unit != unit.unit
                && fix.landed_at > landed_at
                && known_by.iter().any(|name| fix.names.contains(name))
        });
        if is_named {
            fixed.insert(unit.unit);
        }
    }
    Ok(fixed)
}

fn issue_of(conn: &Connection, unit: UnitId) -> Result<Option<IssueRef>> {
    let payload: Option<String> =
        conn.query_row("SELECT payload FROM unit WHERE id = ?1", [unit.0], |row| {
            row.get(0)
        })?;
    Ok(payload.and_then(|payload| serde_json::from_str(&payload).ok()))
}

fn pull_requests(conn: &Connection) -> Result<HashMap<UnitId, Vec<u64>>> {
    let mut numbers: HashMap<UnitId, Vec<u64>> = HashMap::new();
    let mut query = conn.prepare(
        "SELECT DISTINCT unit, json_extract(result, '$.number') FROM effect
         WHERE kind = ?1 AND json_extract(result, '$.number') IS NOT NULL",
    )?;
    let mut rows = query.query([PULL_REQUEST_STEP])?;
    while let Some(row) = rows.next()? {
        numbers
            .entry(UnitId(row.get(0)?))
            .or_default()
            .push(u64::try_from(row.get::<_, i64>(1)?)?);
    }
    Ok(numbers)
}

fn defects_fixed(conn: &Connection) -> Result<Vec<DefectFixed>> {
    let mut query = conn.prepare(
        "SELECT unit, json_extract(result, '$.content') FROM effect
         WHERE kind = 'gather' AND json_extract(input, '$.name') = :assignment
           AND json_extract(result, '$.content') LIKE :label
         ORDER BY id",
    )?;
    let mut rows = query.query(named_params! {
        ":assignment": ASSIGNMENT,
        ":label": format!("%\"{DEFECT}\"%"),
    })?;
    let landed: HashMap<UnitId, i64> = tracker::landed_since(conn, Timestamp::MIN)?
        .into_iter()
        .map(|landed| (landed.unit, landed.at.as_millisecond()))
        .collect();
    let mut fixes = Vec::new();
    while let Some(row) = rows.next()? {
        let unit = UnitId(row.get(0)?);
        let assignment: wf::Value = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
        let is_a_defect = assignment["labels"]
            .as_array()
            .is_some_and(|labels| labels.iter().any(|label| label == DEFECT));
        if let Some(landed_at) = landed.get(&unit).filter(|_| is_a_defect)
            && let Some(at) = issue_of(conn, unit)?
        {
            let body = assignment["body"].as_str().unwrap_or_default();
            fixes.push(DefectFixed {
                unit,
                landed_at: *landed_at,
                names: named_in(body, &at.repo),
            });
        }
    }
    Ok(fixes)
}

fn named_in(body: &str, own_repo: &str) -> BTreeSet<(String, u64)> {
    let in_a_name = |letter: char| letter.is_alphanumeric() || "-_./".contains(letter);
    body.split(|between: char| !in_a_name(between) && between != '#')
        .filter_map(|word| {
            let (before, number) = word
                .split_once("/issues/")
                .or_else(|| word.split_once("/pull/"))
                .or_else(|| word.split_once('#'))?;
            let digits = number
                .split(|end: char| !end.is_ascii_digit())
                .next()
                .unwrap_or_default();
            let repo = match before.trim_start_matches("//github.com/") {
                "" => own_repo,
                named => named,
            };
            Some((repo.to_owned(), digits.parse().ok()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_issue_or_pull_request_is_read_in_each_way_a_body_names_one() {
        let named = |body: &str| named_in(body, "o/r").into_iter().collect::<Vec<_>>();
        let ours = |number| vec![(String::from("o/r"), number)];
        for body in [
            "Broken by #12.",
            "(#12)",
            "since o/r#12, which",
            "https://github.com/o/r/issues/12",
            "see https://github.com/o/r/pull/12#discussion_r1.",
        ] {
            assert_eq!(named(body), ours(12), "{body}");
        }
        assert_eq!(named("other/repo#12"), [(String::from("other/repo"), 12)]);
        for body in ["# 12", "#heading", "12", "o/r"] {
            assert_eq!(named(body), [], "{body}");
        }
    }

    #[test]
    fn a_revert_names_its_commit_and_one_quoted_in_part_is_passed_over() {
        let [revert, commit, other] = ["a", "b", "c"].map(|digit| digit.repeat(40));
        let log = format!(
            "{revert}\nRevert \"Say hello\"\n\n{REVERTS}{commit}, reversing\nchanges made to {other}.\n\n{other}\nSay why\n\n{REVERTS}bbbb.\n"
        );
        assert_eq!(
            reverts(&log),
            BTreeMap::from([(revert, BTreeSet::from([commit]))])
        );
    }
}
