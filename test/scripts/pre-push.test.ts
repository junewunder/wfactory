// .githooks/pre-push, installed with `npm run hooks` in a temp copy of the skill and run by real
// pushes to a local bare origin: clean pushes, a planted type error (committed, then fixed only
// on disk, then pushed from another branch), a failing test, --no-verify, a push that only
// deletes, and a branch without the hook. The copy's suites are a test each (the real ones would
// run this file again, and take minutes); its type check is the real one, over the copy's real
// code. Most pushes are from worktrees of the copy, without node_modules, as a sprint's are.
// Run: node --test test/scripts/
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { workspace, cmd, background, until, has, hasnt, chomp, ROOT } from "../lib/index.ts";

const w = workspace();
const C = w.at("wf"), O = w.at("origin.git");
const SUITES = ["test/scripts", "runtime/test", "tracker/test"];
const SUITES_LINE = "the fast suites (node --test test/scripts/ runtime/test/ tracker/test/) failed";
const TYPECHECK_LINE = "the type check (npm run typecheck) failed";

// The node_modules the type check runs from: this checkout's, else its main checkout's.
const common = chomp(cmd("git", ["rev-parse", "--path-format=absolute", "--git-common-dir"], { cwd: ROOT, env: w.env }).stdout);
const NM = [ROOT, path.dirname(common)].map((d) => path.join(d, "node_modules")).find((d) => fs.existsSync(d));
assert.ok(NM, "no node_modules for the type check: run npm install, once");

// The copy: the skill's files as they stand (tracked and new, not ignored), its suites a test each.
const files = cmd("git", ["ls-files", "-z", "-co", "--exclude-standard"], { cwd: ROOT, env: w.env }).stdout.split("\0").filter(Boolean);
for (const f of files) {
  if (SUITES.some((s) => f.startsWith(`${s}/`)) || !fs.existsSync(path.join(ROOT, f))) continue;
  fs.mkdirSync(path.dirname(path.join(C, f)), { recursive: true });
  fs.copyFileSync(path.join(ROOT, f), path.join(C, f));
  fs.chmodSync(path.join(C, f), fs.statSync(path.join(ROOT, f)).mode);
}
const write = (dir: string, f: string, text: string) => { fs.mkdirSync(path.dirname(path.join(dir, f)), { recursive: true }); fs.writeFileSync(path.join(dir, f), text); };
// The scripts suite's test also sees that git's own variables (GIT_DIR and the like, which git
// sets for a hook) don't reach the suites, which run git in repos of their own.
write(C, "test/scripts/ok.test.ts", `import { test } from "node:test";
import assert from "node:assert/strict";
test("git's variables don't reach the suites", () => {
  for (const k of ["GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE", "GIT_PREFIX"]) assert.equal(process.env[k], undefined, k);
});
`);
for (const s of SUITES.slice(1)) write(C, `${s}/ok.test.ts`, `import { test } from "node:test";\ntest("ok", () => {});\n`);
fs.symlinkSync(NM!, path.join(C, "node_modules"));
w.git(C, "init", "-q");
w.git(C, "add", "-A");
w.git(C, "commit", "-qm", "the skill");
w.git(w.top, "init", "-q", "--bare", O);
w.git(C, "remote", "add", "origin", O);
const install = cmd("npm", ["run", "-s", "hooks"], { cwd: C, env: w.env });
assert.equal(install.code, 0, install.stderr);

const push = (dir: string, ...a: string[]) => cmd("git", ["push", "-q", ...a], { cwd: dir, env: w.env, merged: true, timeout: 120 });
const onOrigin = (b: string) => cmd("git", ["rev-parse", "-q", "--verify", `refs/heads/${b}`], { cwd: O, env: w.env }).code === 0;
// A worktree of the copy on a branch of its own, with these files changed (null: removed) and
// committed.
function worktree(name: string, files: Record<string, string | null>) {
  const d = w.at(name);
  w.git(C, "worktree", "add", "-q", "-b", name, d);
  for (const [f, text] of Object.entries(files)) if (text === null) fs.rmSync(path.join(d, f)); else write(d, f, text);
  w.git(d, "add", "-A");
  w.git(d, "commit", "-qm", name);
  return d;
}

describe("npm run hooks", () => {
  test("points core.hooksPath at the main checkout's .githooks", () => { assert.equal(w.git(C, "config", "core.hooksPath"), path.join(fs.realpathSync(C), ".githooks")); });
});

describe("a clean push", () => {
  const r = push(C, "origin", "HEAD:refs/heads/clean");
  test("goes through", () => { assert.equal(r.code, 0, r.stdout); assert.ok(onOrigin("clean")); });
  test("after the type check and the suites", () => { has(r.stdout, "pre-push: the type check"); has(r.stdout, "pre-push: the fast suites"); });
});

describe("a clean push from a worktree", () => {
  const r = push(worktree("good", { "notes.md": "notes\n" }), "origin", "HEAD");
  test("goes through", () => { assert.equal(r.code, 0, r.stdout); assert.ok(onOrigin("good")); });
});

const PLANTED = "runtime/src/planted.ts";
describe("a planted type error", () => {
  const d = worktree("typo", { [PLANTED]: `export const planted: number = "not a number";\n` });
  const r = push(d, "origin", "HEAD");
  test("refuses the push, naming the type check", () => {
    assert.notEqual(r.code, 0, r.stdout);
    has(r.stdout, `pre-push: ${TYPECHECK_LINE}`);
    assert.ok(!onOrigin("typo"));
  });
  test("says how to skip it", () => { has(r.stdout, "--no-verify"); });
  test("shows the error", () => { has(r.stdout, "runtime/src/planted.ts"); });
  test("doesn't go on to the suites", () => { hasnt(r.stdout, "pre-push: the fast suites"); });
  test("leaves no worktree of its own behind", () => { hasnt(w.git(C, "worktree", "list"), "pre-push-"); });
  test("fixed on disk but not committed, still refused", () => {
    write(d, PLANTED, "export const planted = 1;\n");
    const n = push(d, "origin", "HEAD");
    assert.notEqual(n.code, 0, n.stdout);
    has(n.stdout, TYPECHECK_LINE);
  });
  test("pushed from a clean checkout of another branch, still refused", () => {
    const n = push(C, "origin", "typo");
    assert.notEqual(n.code, 0, n.stdout);
    has(n.stdout, TYPECHECK_LINE);
    assert.ok(!onOrigin("typo"));
  });
});

describe("a branch without the hook", () => {
  const d = worktree("old", { ".githooks/pre-push": null, [PLANTED]: `export const planted: number = "not a number";\n` });
  const r = push(d, "origin", "HEAD");
  test("is checked by the main checkout's", () => {
    assert.notEqual(r.code, 0, r.stdout);
    has(r.stdout, TYPECHECK_LINE);
    assert.ok(!onOrigin("old"));
  });
});

describe("a failing test", () => {
  const d = worktree("fails", { "runtime/test/fails.test.ts": `import { test } from "node:test";\nimport assert from "node:assert/strict";\ntest("planted", () => { assert.fail("planted failure"); });\n` });
  const r = push(d, "origin", "HEAD");
  test("refuses the push, naming the suites", () => {
    assert.notEqual(r.code, 0, r.stdout);
    has(r.stdout, `pre-push: ${SUITES_LINE}`);
    hasnt(r.stdout, TYPECHECK_LINE);
    assert.ok(!onOrigin("fails"));
  });
  test("shows the failure", () => { has(r.stdout, "planted failure"); });
  test("--no-verify pushes anyway", () => {
    const n = push(d, "--no-verify", "origin", "HEAD");
    assert.equal(n.code, 0, n.stdout);
    assert.ok(onOrigin("fails"));
  });
  test("a push that only deletes checks nothing", () => {
    const n = push(d, "origin", "--delete", "clean");
    assert.equal(n.code, 0, n.stdout);
    hasnt(n.stdout, "pre-push:");
    assert.ok(!onOrigin("clean"));
  });
});

// A test that hangs, noting its process in pidFile once it does.
const hanging = (name: string, pidFile: string) => worktree(name, { "runtime/test/hangs.test.ts": `import { test } from "node:test";\nimport fs from "node:fs";\ntest("planted hang", () => new Promise(() => { fs.writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); setInterval(() => {}, 1000); }));\n` });
const gone = (pid: number) => { try { process.kill(pid, 0); return false; } catch { return true; } };

describe("a test that hangs", () => {
  const pidFile = w.at("hangs.pid");
  const d = hanging("hangs", pidFile);
  const t0 = Date.now();
  // (The type check, about a second, is under the same limit.)
  const r = cmd("git", ["push", "-q", "origin", "HEAD"], { cwd: d, env: { ...w.env, PRE_PUSH_LIMIT: "10" }, merged: true, timeout: 150 });
  const took = (Date.now() - t0) / 1000;
  test("refuses the push once the time limit runs out", () => {
    assert.notEqual(r.code, 0, r.stdout);
    assert.ok(!onOrigin("hangs"));
    // (The worktree and the type check come first, under their own limit.)
    assert.ok(took < 90, `took ${took} s`);
  });
  test("saying the suites took longer than their limit, and how to skip it", () => {
    has(r.stdout, "pre-push: the fast suites (node --test test/scripts/ runtime/test/ tracker/test/) took longer than its time limit (10 s, PRE_PUSH_LIMIT)");
    has(r.stdout, "--no-verify");
  });
  test("and the hanging test's process is stopped with it", () => {
    const pid = Number(fs.readFileSync(pidFile, "utf8"));
    assert.ok(pid > 0);
    assert.ok(gone(pid), "the planted test still runs");
  });
});

describe("a Ctrl-C while the suites run", () => {
  const pidFile = w.at("hangs2.pid");
  const d = hanging("hangs2", pidFile);
  test("stops them, and the push", async () => {
    // As a terminal's Ctrl-C: SIGINT to the push's process group.
    const b = background("git", ["push", "-q", "origin", "HEAD"], { cwd: d, env: w.env, group: true });
    await until(() => fs.existsSync(pidFile), "the planted test hangs", 90);
    const pid = Number(fs.readFileSync(pidFile, "utf8"));
    process.kill(-b.pid!, "SIGINT");
    await b.end(30);
    await until(() => gone(pid), "the planted test is stopped", 20);
    assert.ok(!onOrigin("hangs2"));
  });
});

describe("a systemd manager that doesn't answer", { skip: process.platform !== "linux" && "systemd's" }, () => {
  // A systemd-run that hangs, as a stuck manager's does.
  fs.writeFileSync(w.at("bin/systemd-run"), "#!/bin/sh\nexec sleep 60\n", { mode: 0o755 });
  const t0 = Date.now();
  const r = push(worktree("stuck", { "notes.md": "stuck\n" }), "origin", "HEAD");
  const took = (Date.now() - t0) / 1000;
  fs.rmSync(w.at("bin/systemd-run"));
  test("refuses the push at once, saying so", () => {
    assert.notEqual(r.code, 0, r.stdout);
    assert.ok(!onOrigin("stuck"));
    has(r.stdout, "the user's systemd manager didn't start a scope within 5 s");
    has(r.stdout, "--no-verify");
    hasnt(r.stdout, "pre-push: the type check");
    assert.ok(took < 30, `took ${took} s`);
  });
});
