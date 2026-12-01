// review.ts on its own: reading a review's verdict from its transcript, the reviewer's model, and
// its prompt. (test/branches/review.test.ts runs the review through the loop.) Run: node --test runtime/test/
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { tempDir } from "../../test/lib/index.ts";
import path from "node:path";
import { reviewModel, reviewPrompt, verdictOf } from "../src/review.ts";
import { evidencePaths } from "../src/review-paths.ts";
import { changeSince, earlierReview } from "../src/review-since.ts";
import { spawnSync } from "node:child_process";

const d = tempDir("review-");
const transcript = (...lines: unknown[]) => { const f = path.join(d, `t${Math.random()}.jsonl`); fs.writeFileSync(f, lines.map((l) => typeof l === "string" ? l : JSON.stringify(l)).join("\n") + "\n"); return f; };
const result = (o: object) => ({ type: "result", is_error: false, ...o });

test("a verdict: the result's structured output", () => {
  assert.deepEqual(verdictOf(transcript({ type: "system" }, result({ structured_output: { verdict: "pass", findings: [] } }))), { verdict: "pass" });
  assert.deepEqual(verdictOf(transcript(result({ structured_output: { verdict: "fix", findings: ["a.ts:1: wrong", " ", "b.ts:2: also"] } }))), { verdict: "fix", findings: "- a.ts:1: wrong\n- b.ts:2: also" });
});
test("  else JSON in the result's text", () => {
  assert.deepEqual(verdictOf(transcript(result({ result: 'Here it is: {"verdict":"fix","findings":["c.ts:3: off by one"]} done' }))), { verdict: "fix", findings: "- c.ts:3: off by one" });
});
test("  a fix naming none is still a fix", () => {
  const v = verdictOf(transcript(result({ structured_output: { verdict: "fix", findings: [" "] } })));
  assert.equal(v?.verdict, "fix");
  assert.match((v as { findings: string }).findings, /named none/);
});
test("  none to be had: no result, an error, text that isn't one", () => {
  assert.equal(verdictOf(transcript({ type: "system" })), null);
  assert.equal(verdictOf(transcript(result({ is_error: true, structured_output: { verdict: "pass", findings: [] } }))), null);
  assert.equal(verdictOf(transcript(result({ result: "looks fine to me" }))), null);
  assert.equal(verdictOf(transcript(result({ structured_output: { verdict: "maybe", findings: [] } }))), null);
  assert.equal(verdictOf(path.join(d, "missing.jsonl")), null);
});

test("the reviewer's model: review_model, else the lane's", () => {
  assert.equal(reviewModel({ review_model: "opus" }, "sonnet"), "opus");
  assert.equal(reviewModel({}, "sonnet"), "sonnet");
  assert.equal(reviewModel(null, ""), "");
  assert.equal(reviewModel({ review_model: "bad model; rm" }, "sonnet"), "sonnet");
});

test("its prompt: the card, the standards and the diff; a long diff is left in its file", () => {
  const r = { unit: "g/a", title: "Unit a (g/a)", card: "Next: Unit a (g/a)\n", diff: "+one line\n", standards: "Name things plainly.\n" };
  const p = reviewPrompt(r, "/x/diff.patch");
  for (const s of ["Unit a (g/a)", "Next: Unit a (g/a)", "Name things plainly.", "+one line"]) assert.ok(p.includes(s), s);
  assert.ok(!p.includes("/x/diff.patch"));
  assert.ok(!reviewPrompt({ ...r, standards: "" }, "/x/diff.patch").includes("CODING_STANDARDS.md"));
  const big = reviewPrompt({ ...r, diff: "+x\n".repeat(60_000) }, "/x/diff.patch");
  assert.ok(big.includes("/x/diff.patch") && big.length < 10_000);
});

test("  the evidence is held to the card's check, whatever the diff", () => {
  const p = reviewPrompt({ unit: "g/a", title: "Unit a (g/a)", card: "  Evidence: the soak wasn't reproduced\n", diff: "+x\n", standards: "" }, "/x/diff.patch");
  assert.match(p, /Hold it to the card's check/);
  assert.match(p, /split off into another unit/);
});
test("  other groups' builds the branch changes, when there are any", () => {
  const r = { unit: "g/a", title: "Unit a (g/a)", card: "c\n", diff: "+x\n", standards: "" };
  const p = reviewPrompt({ ...r, affected: "marth\tchanged its build: fbx (grabs.py)" }, "/x/diff.patch");
  assert.ok(p.includes("marth\tchanged its build: fbx (grabs.py)"));
  assert.match(p, /built or checked for at least one of them/);
  assert.ok(!reviewPrompt(r, "/x/diff.patch").includes("changes the build of these groups"));
  assert.ok(!reviewPrompt({ ...r, affected: " \n" }, "/x/diff.patch").includes("changes the build of these groups"));
});

// 22 Nov: a reviewer's Glob didn't list a strip folder under work/ (Glob lists files), so it said
// the folder didn't exist and sent the unit back. The loop looks the Evidence's paths up for it.
test("the Evidence's paths, looked up: folders, files, and what isn't there", () => {
  const root = tempDir("review-paths-");
  fs.mkdirSync(path.join(root, "work/logs/look/381-strip"), { recursive: true });
  for (const x of ["a.png", "b.png"]) fs.writeFileSync(path.join(root, "work/logs/look/381-strip", x), "x");
  fs.mkdirSync(path.join(root, "src")); fs.writeFileSync(path.join(root, "src/a.ts"), "12345");
  const card = [
    "Unit a (g/a): ready",
    "  Evidence: strip at `work/logs/look/381-strip` (frames 1-9); src/a.ts:12, src/a.ts:40; work/logs/look/missing.json, unit/g/a, g/a, https://x.org/a/b, work/*.png, ./src/",
    "  Next: something else entirely/with a slash",
  ].join("\n");
  const out = evidencePaths(card, root).split("\n");
  assert.match(out[0], /^- work\/logs\/look\/381-strip: a folder, 2 entries, last changed \d{4}-\d\d-\d\d \d\d:\d\d$/);
  assert.match(out[1], /^- src\/a\.ts: a file, 5 bytes, last changed /);
  assert.equal(out[2], "- work/logs/look/missing.json: not there");
  assert.match(out[3], /^- \.\/src: a folder, 1 entry/);
  assert.equal(out.length, 4, out.join("\n"));
});
test("  an Evidence over several lines (printed unindented after the first): every line read", () => {
  const root = tempDir("review-paths-");
  fs.mkdirSync(path.join(root, "work/a"), { recursive: true }); fs.mkdirSync(path.join(root, "docs")); fs.writeFileSync(path.join(root, "docs/x.md"), "x");
  const card = "Unit a (g/a): merging\n  Evidence: built the strips:\n- work/a/\n- docs/x.md\n  Notes from earlier attempts:\n    - work/b\n";
  const out = evidencePaths(card, root);
  assert.match(out, /^- work\/a: a folder, 0 entries/m);
  assert.match(out, /^- docs\/x\.md: a file/m);
  assert.ok(!out.includes("work/b"), "the next field isn't the Evidence");
});
test("  none cited, or no Evidence: nothing", () => {
  assert.equal(evidencePaths("Unit a (g/a)\n  Evidence: ran the check, all green\n", d), "");
  assert.equal(evidencePaths("Unit a (g/a)\n  Next: work/x\n", d), "");
});
test("  the prompt hands them over, and warns that Glob lists no folders", () => {
  const r = { unit: "g/a", title: "Unit a (g/a)", card: "c\n", diff: "+x\n", standards: "" };
  const p = reviewPrompt({ ...r, paths: "- work/x: a folder, 2 entries, last changed 2026-11-21 18:01" }, "/x/diff.patch");
  assert.ok(p.includes("- work/x: a folder, 2 entries"));
  assert.match(p, /Take these as found/);
  assert.match(p, /Glob matches files, not folders/);
  assert.ok(!reviewPrompt(r, "/x/diff.patch").includes("Take these as found"));
});

// Nov 2026, one factory: 9 of 17 reviews of a branch already sent back sent it back again (15 of
// 43 first reviews did). The second review read the same card and diff from the top and asked for
// what the first hadn't. A later review is held to the fixes asked and what changed since.
test("a branch sent back before: the prompt holds the review to the fixes asked and what changed since", () => {
  const r = { unit: "g/a", title: "Unit a (g/a)", card: "c\n", diff: "+one\n+two\n", standards: "" };
  const p = reviewPrompt({ ...r, earlier: { since: "+two\n", evidence: "ran the soak on three of five" } }, "/x/diff.patch");
  assert.match(p, /This branch was reviewed before and sent back/);
  assert.match(p, /1\. The fixes that review asked for\. Each is made, or answered/);
  assert.match(p, /2\. What changed on the branch since that review, given below\. Nobody has reviewed that: read every hunk/);
  assert.match(p, /What that review read and didn't fault is not reopened/);
  assert.ok(p.includes("What changed on the branch since that review (outside tracker/, and without what main's merges brought in):\n\n```diff\n+two\n\n```"), p);
  assert.match(p, /The exceptions, anywhere in the diff: a bug that would break what main builds or runs or lose data, a secret, a test weakened to pass\./);
  assert.match(p, /still counts where the Evidence now is shorter on it \("as before"\), for what the change since doesn't touch/);
  assert.ok(p.includes("+one\n+two"), "the whole diff is there too");
  assert.ok(p.includes("The Evidence that review read") && p.includes("ran the soak on three of five"));
  assert.match(p, /Answer "pass" unless something should be fixed before this lands \(in the fixes asked or the change since, on a branch reviewed before\):/);
  assert.ok(p.indexOf("This branch was reviewed before") > p.indexOf("Hold it to the card's check"), "after what it narrows");
});
test("  a first review: none of that", () => {
  const p = reviewPrompt({ unit: "g/a", title: "Unit a (g/a)", card: "c\n", diff: "+one\n", standards: "" }, "/x/diff.patch");
  for (const x of ["reviewed before", "since that review", "The Evidence that review read", "on a branch reviewed before"]) assert.ok(!p.includes(x), x);
});
test("  nothing changed since but its record: said so; no Evidence then: left out", () => {
  const p = reviewPrompt({ unit: "g/a", title: "Unit a (g/a)", card: "c\n", diff: "+one\n", standards: "", earlier: { since: "", evidence: "" } }, "/x/diff.patch");
  assert.match(p, /Nothing outside tracker\/ has changed on the branch since that review: only its record has/);
  assert.ok(!p.includes("The Evidence that review read"));
});
test("  a long change since is left in its file, beside the diff's", () => {
  const p = reviewPrompt({ unit: "g/a", title: "Unit a (g/a)", card: "c\n", diff: "+one\n", standards: "", earlier: { since: "+x\n".repeat(60_000), evidence: "" } }, "/x/diff.patch");
  assert.ok(p.includes("too long to give here: it's in /x/since.patch") && p.length < 10_000);
});

// A lane's clone, as landing.ts has it at a review: on the unit's branch, main merged in.
function branchRepo() {
  const root = tempDir("review-since-");
  const env = { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t", GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" };
  const sh = (script: string) => { const x = spawnSync("bash", ["-euo", "pipefail", "-c", script], { cwd: root, encoding: "utf8", env }); if (x.status !== 0) throw new Error(`${script}: ${x.stderr}`); return x.stdout.trim(); };
  sh(`git init -q -b main . && mkdir tracker && echo '{}' > tracker/state.json && printf 'a\nb\nc\n' > shared.txt && echo base > other.txt && git add -A && git commit -qm init
    git checkout -q -b unit/g/a && echo first > work.txt && printf -- '-- a comment\ncode()\n' > x.lua && git add -A && git commit -qm 'the work'`);
  return { root, sh };
}
const inRepo = <T>(root: string, fn: () => T): T => { const was = process.cwd(); process.chdir(root); try { return fn(); } finally { process.chdir(was); } };

test("what changed on a branch since the commit a review read: the session's later work, not what main brought in", () => {
  const { root, sh } = branchRepo();
  const then = sh("git rev-parse HEAD");
  // Main moves (a file the branch doesn't touch, and another part of one it does), the branch
  // merges it, and the fixing session changes one file and its tracker record.
  sh(`git checkout -q main && echo moved > other.txt && echo new > main-only.txt && git add -A && git commit -qm 'main moves'
    git checkout -q unit/g/a && printf 'a\nb\nc\nmine\n' > shared.txt && git commit -qam 'the work, on a file of main' && true`);
  const then2 = sh("git rev-parse HEAD");
  sh(`git checkout -q main && printf 'A\nb\nc\n' > shared.txt && git commit -qam 'main changes the same file'
    git checkout -q unit/g/a && git merge -q --no-edit main && echo second >> work.txt && echo '{"x":1}' > tracker/state.json && git add -A && git commit -qm 'the fix'`);
  for (const t of [then, then2]) {
    const since = inRepo(root, () => changeSince(t, "main"))!;
    assert.match(since, /^\+second$/m);
    assert.doesNotMatch(since, /other\.txt|main-only\.txt|^\+A$/m, "main's own changes aren't the branch's, even to a file it works on");
    assert.doesNotMatch(since, /tracker\//);
    assert.doesNotMatch(since, /x\.lua/, "a file of the branch's the session left alone");
  }
  assert.match(inRepo(root, () => changeSince(then, "main"))!, /^\+mine$/m);
  assert.doesNotMatch(inRepo(root, () => changeSince(then2, "main"))!, /shared\.txt/, "read by that review already");
});
test("  only its record changed, and main merged in: nothing", () => {
  const { root, sh } = branchRepo();
  const then = sh("git rev-parse HEAD");
  sh(`git checkout -q main && echo moved > other.txt && git add -A && git commit -qm 'main moves'
    git checkout -q unit/g/a && git merge -q --no-edit main && echo '{"x":1}' > tracker/state.json && git add -A && git commit -qm 'recorded again'`);
  assert.equal(inRepo(root, () => changeSince(then, "main")), "");
});
test("  a removed line that starts with dashes, and a file deleted since, both show", () => {
  const { root, sh } = branchRepo();
  const then = sh("git rev-parse HEAD");
  sh(`printf 'code()\n' > x.lua && git rm -q work.txt && git commit -qam 'the fix'`);
  const since = inRepo(root, () => changeSince(then, "main"))!;
  assert.match(since, /^--- a comment$/m);
  assert.match(since, /deleted file mode/);
});
// (A comparison of each file's added and removed lines, tried first, saw none of these.)
test("  a line moved, a binary changed again, a mode, a rename undone: each shows", () => {
  const { root, sh } = branchRepo();
  sh(`printf 'one\ntwo\nthree\n' > order.txt && printf '\\000\\001first' > blob.bin && echo run > tool.sh && git mv other.txt renamed.txt && git add -A && git commit -qm 'more work'`);
  const then = sh("git rev-parse HEAD");
  sh(`printf 'two\nthree\none\n' > order.txt && printf '\\000\\001second' > blob.bin && chmod +x tool.sh && git mv renamed.txt other.txt && git add -A && git commit -qm 'the fix'`);
  const since = inRepo(root, () => changeSince(then, "main"))!;
  assert.match(since, /^diff --git a\/order\.txt b\/order\.txt$/m);
  assert.match(since, /Binary files a\/blob\.bin and b\/blob\.bin differ/);
  assert.match(since, /^old mode 100644\nnew mode 100755$/m);
  assert.match(since, /renamed\.txt/);
});
test("  a commit that isn't under the branch (it was started again), one on main already, or none: can't be worked out", () => {
  const { root, sh } = branchRepo();
  const then = sh("git rev-parse HEAD");
  sh("git checkout -q main && git branch -q -D unit/g/a && git checkout -q -b unit/g/a && echo again > work.txt && git add -A && git commit -qm 'started again'");
  inRepo(root, () => {
    assert.equal(changeSince(then, "main"), null);
    assert.equal(changeSince("", "main"), null);
    assert.equal(changeSince("not-a-commit", "main"), null);
    assert.equal(changeSince(then, "no-such-main"), null);
  });
  // Its round landed by hand, and the unit was opened again later: the old commit is under the new branch.
  const landed = sh("git rev-parse HEAD");
  sh("git checkout -q main && git merge -q --no-ff --no-edit unit/g/a && git checkout -q unit/g/a && git merge -q main && echo more >> work.txt && git commit -qam 'a new round'");
  assert.equal(inRepo(root, () => changeSince(landed, "main")), null);
});
test("  main merged in with a conflict settled since: can't be told from the session's work, so a whole review", () => {
  const { root, sh } = branchRepo();
  sh("printf 'a\\nB\\nc\\n' > shared.txt && git commit -qam 'the work touches a shared line'");
  const then = sh("git rev-parse HEAD");
  sh(`git checkout -q main && printf 'a\nBB\nc\n' > shared.txt && git commit -qam 'main changes that line too'
    git checkout -q unit/g/a && (git merge -q --no-edit main || true) && printf 'a\nB and BB\nc\n' > shared.txt && git add -A && git commit -qm 'Merge main, settled'`);
  assert.equal(inRepo(root, () => changeSince(then, "main")), null);
});
test("what the tracker kept of an earlier review (state --sent-back), made what the next is given", () => {
  const { root, sh } = branchRepo();
  const then = sh("git rev-parse HEAD");
  sh("echo second >> work.txt && git commit -qam 'the fix'");
  inRepo(root, () => {
    const e = earlierReview(JSON.stringify({ commit: then, evidence: " ran three of five\n" }), "main")!;
    assert.match(e.since, /^\+second$/m);
    assert.equal(e.evidence, "ran three of five");
    // Never sent back, a tracker that says something else, a commit not under the branch: a review like a first one.
    for (const x of ["", "merging", "{}", JSON.stringify({ commit: "0".repeat(40), evidence: "x" })]) assert.equal(earlierReview(x, "main"), undefined, x);
  });
});
