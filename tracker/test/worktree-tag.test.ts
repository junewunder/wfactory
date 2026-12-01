// A sweep's or a sprint's workers are subagents of the foreman's session, so they share its
// session ID, each in a git worktree of its own. The tag a tracker command goes by (no
// FACTORY_TAG) has the worktree's name after the session's, so each worker is a session of its
// own: a second claim of a unit one of them has is refused, and `busy --live` shows each the
// groups the others are working on (#39). The checkout itself keeps the session's tag.
// Run: node --test tracker/test/
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { trackerRepo, has, cmd, TRACKER } from "../../test/lib/index.ts";

const SESSION = "f0e1d2c3-aaaa-bbbb-cccc-0123456789ab";
const f = trackerRepo("repo", { CLAUDE_CODE_SESSION_ID: SESSION, FACTORY_EVIDENCE_MIN: "0" });
f.setup(["init", "--title", "Worktree tags"], { FACTORY_STATE: "local" });
f.setup(["add-group", "ga", "--title", "Group A"], { FACTORY_STATE: "local" });
f.setup(["add-unit", "ga/one", "--title", "A one"], { FACTORY_STATE: "local" });
f.setup(["add-group", "gb", "--title", "Group B"], { FACTORY_STATE: "local" });
f.setup(["add-unit", "gb/one", "--title", "B one"], { FACTORY_STATE: "local" });
f.git("add", "-A"); f.git("commit", "-qm", "a tracker"); f.git("branch", "-q", "-M", "main");
const bare = path.join(f.top, "origin.git");
f.git("clone", "-q", "--bare", f.dir, bare);
f.git("remote", "add", "origin", bare);
f.ok(["state-branch"]);
const wt = (n: string) => { const d = path.join(f.top, n); f.git("worktree", "add", "-q", "-b", `unit/${n}`, d); return d; };
const one = wt("worker-one"), two = wt("worker-two");
// (Each fetches origin's state: another worktree may have written it a moment ago.)
const run = (dir: string, a: string[], add: NodeJS.ProcessEnv = {}) => cmd(process.execPath, [TRACKER, ...a], { cwd: dir, env: { ...f.env, FACTORY_FETCH_EVERY: "0", ...add } });

describe("workers in worktrees of one session", () => {
  test("one worker claims a unit", () => {
    const r = run(one, ["claim", "ga/one", "--branch"]);
    assert.equal(r.code, 0, r.stdout + r.stderr);
  });
  test("  another's claim of it is refused, naming the first worker's session", () => {
    const r = run(two, ["claim", "ga/one", "--branch"]);
    assert.notEqual(r.code, 0, r.stdout + r.stderr);
    has(r.stderr, `is in progress in session ${SESSION.slice(0, 8)}-worker-one`);
  });
  test("  the other worker's busy --live names the first's group", () => {
    const r = run(two, ["busy", "--live"]);
    assert.equal(r.code, 0, r.stderr);
    assert.deepEqual(r.stdout.trim().split(/\s+/), ["ga"]);
  });
  test("  the first's own doesn't", () => {
    const r = run(one, ["claim", "gb/one", "--branch"]);
    assert.equal(r.code, 0, r.stdout + r.stderr);
    assert.equal(run(one, ["busy", "--live"]).stdout.trim(), "");
  });
  test("the checkout itself (the foreman) goes by the session's tag, and sees both", () => {
    has(run(f.dir, ["show", "ga/one"]).stdout, `session ${SESSION.slice(0, 8)}-worker-one`);
    assert.deepEqual(run(f.dir, ["busy", "--live"]).stdout.trim().split(/\s+/), ["ga", "gb"]);
    const r = run(f.dir, ["claim", "ga/one"]);
    has(r.stderr, `is in progress in session ${SESSION.slice(0, 8)}-worker-one`);
  });
  test("the foreman's unclaim of a worker's unit is refused, saying to give it back in the worker's worktree", () => {
    const r = run(f.dir, ["unclaim", "gb/one"]);
    assert.notEqual(r.code, 0, r.stdout + r.stderr);
    has(r.stderr, `claimed by session ${SESSION.slice(0, 8)}-worker-one, another worktree of this Claude session (a sweep's or a sprint's worker, or its foreman): give it back in that worktree (run this there), where what it did is; if that worktree is gone, \`just reopen gb/one\``);
  });
  test("  another worker's is refused the same way", () => {
    has(run(two, ["unclaim", "ga/one"]).stderr, `claimed by session ${SESSION.slice(0, 8)}-worker-one, another worktree of this Claude session`);
  });
  test("  in the worker's worktree, it's given back", () => {
    const r = run(one, ["unclaim", "gb/one"]);
    assert.equal(r.code, 0, r.stdout + r.stderr);
    assert.deepEqual(run(f.dir, ["busy", "--live"]).stdout.trim().split(/\s+/), ["ga"]);
  });
  test("  with the worktree gone, reopen from the checkout frees it", () => {
    const r = run(f.dir, ["reopen", "ga/one"]);
    assert.equal(r.code, 0, r.stdout + r.stderr);
    assert.equal(run(f.dir, ["busy", "--live"]).stdout.trim(), "");
  });
  test("FACTORY_TAG, as a lane's sessions have it, is kept as it is, in a worktree too", () => {
    const r = run(one, ["claim", "gb/one"], { FACTORY_TAG: "lane1" });
    assert.equal(r.code, 0, r.stdout + r.stderr);
    assert.match(run(f.dir, ["show", "gb/one"]).stdout, /\(session lane1 on testhost\)/);
  });
});

// A factory whose root is a folder inside its repo: the worktree's .git is found from the root up.
describe("a factory in a folder of its repo", () => {
  const g = trackerRepo("nested", { CLAUDE_CODE_SESSION_ID: SESSION, FACTORY_EVIDENCE_MIN: "0", FACTORY_STATE: "local" });
  const sub = path.join(g.dir, "factory-here");
  const at = (dir: string, a: string[]) => cmd(process.execPath, [TRACKER, ...a], { cwd: dir, env: g.env });
  test("a worker's claim in a worktree of it is by the worktree's session", () => {
    fs.mkdirSync(sub);
    assert.equal(at(sub, ["init", "--title", "Nested"]).code, 0);
    at(sub, ["add-group", "gn", "--title", "Nested group"]); at(sub, ["add-unit", "gn/one", "--title", "N one"]);
    g.git("add", "-A"); g.git("commit", "-qm", "a tracker in a folder");
    const w = path.join(g.top, "nested-worker");
    g.git("worktree", "add", "-q", "-b", "unit/nested", w);
    const r = at(path.join(w, "factory-here"), ["claim", "gn/one"]);
    assert.equal(r.code, 0, r.stdout + r.stderr);
    assert.match(at(path.join(w, "factory-here"), ["show", "gn/one"]).stdout, new RegExp(`\\(session ${SESSION.slice(0, 8)}-nested-worker on testhost\\)`));
  });
});
