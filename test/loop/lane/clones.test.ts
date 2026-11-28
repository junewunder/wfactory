// A second lane: a plain clone beside the checkout, sharing work/, with the checkout's .env, its
// copy of the skill and a project's lane-setup; a worker's worktree given the same; without an
// origin, lane 1 is the checkout itself. factory/lane.sh dir and worktree, the real command, in
// the factory's checkout. Run: node --test test/loop/
// Setup goes before a test's checks (or in an after() hook), so a failing check can't skip it.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { chomp, cmd, has, readOr } from "../../lib/index.ts";
import { laneFactory } from "./helpers.ts";

const f = laneFactory("lane-clones", "other");
const { w, F } = f;
const laneDir = (k: string, cwd = F) => cmd(path.join(cwd, "factory/lane.sh"), ["dir", k], { cwd, env: w.env });
const git = (...args: string[]) => w.git(F, ...args);
const land = (msg: string) => { git("commit", "-qm", msg); git("pull", "-q", "--rebase", "origin", "main"); git("push", "-q", "origin", "HEAD:main"); };
const excluded = (d: string) => readOr(path.join(d, ".git/info/exclude")).split("\n");
fs.mkdirSync(path.join(F, "work")); fs.writeFileSync(path.join(F, "work/x"), "data\n");

describe("a second lane: a plain clone beside the checkout, sharing work/", () => {
  const d = `${F}-lane2`;
  test("lane 2's checkout is beside the first", () => { assert.equal(chomp(laneDir("2").stdout), d); });
  test("  its work/ is the machine's one work/", () => {
    assert.ok(fs.lstatSync(path.join(d, "work")).isSymbolicLink());
    assert.equal(readOr(path.join(d, "work/x")), "data\n");
  });
  test("  a plain clone, not a worktree", () => {
    assert.ok(fs.statSync(path.join(d, ".git")).isDirectory());
    assert.ok(!w.git(d, "worktree", "list").includes(`${F} `));
  });
  test("lane 1 has its own clone too (the checkout stays on main)", () => { assert.equal(chomp(laneDir("1").stdout), `${F}-lane1`); });
  test("lane.sh dir: lanes count from 1", () => { assert.equal(laneDir("0").code, 2); });
});

// What a new clone gets besides work/: .env, the recipes' link, a project's lane-setup.
describe("a new clone: .env, the recipes' link, a project's lane-setup", () => {
  const d = `${F}-lane3`;
  let r: ReturnType<typeof laneDir>;
  test("a new clone prints only its checkout", () => {
    fs.writeFileSync(path.join(F, ".env"), "SECRET=1\n");
    // (No #! line: the shell runs such a script itself.)
    fs.writeFileSync(path.join(F, "factory/lane-setup"), "pwd > setup.ran\necho setting up\n", { mode: 0o755 });
    git("add", "factory/lane-setup"); land("lane-setup");
    r = laneDir("3");
    assert.equal(r.stdout, `${d}\n`);
  });
  test("  and says on stderr what it made", () => { has(r.stderr, `made lane 3's clone at ${d}`); });
  test("  its .env is the checkout's", () => { assert.equal(fs.readlinkSync(path.join(d, ".env")), path.join(F, ".env")); });
  test("  its recipes are the checkout's copy of the skill", () => { assert.equal(fs.readlinkSync(path.join(d, ".tracker/skill")), fs.readlinkSync(path.join(F, ".tracker/skill"))); });
  test("  factory/lane-setup ran in it", () => { assert.equal(readOr(path.join(d, "setup.ran")), `${d}\n`); });
  test("    its output on stderr", () => { has(r.stderr, "setting up"); });
  test("  the links are never committed", () => { assert.ok(excluded(d).includes("/work") && excluded(d).includes("/.env")); });
  test("  lane-setup runs only once", () => {
    fs.rmSync(path.join(d, "setup.ran"));
    laneDir("3");
    assert.ok(!fs.existsSync(path.join(d, "setup.ran")));
  });
  test("a lane's clone finds the others beside the first checkout", () => { assert.equal(chomp(laneDir("2", d).stdout), `${F}-lane2`); });
  test("a lane whose work/ link went missing gets it back", () => {
    fs.rmSync(path.join(d, "work"));
    laneDir("3");
    assert.ok(fs.lstatSync(path.join(d, "work")).isSymbolicLink());
    assert.equal(readOr(path.join(d, "work/x")), "data\n");
  });
  test("  excluded once", () => { assert.equal(excluded(d).filter((l) => l === "/work").length, 1); });
});

// A sweep's or a sprint's worker runs in a git worktree of the checkout, which its harness makes
// bare: no work/, no .env, no lane-setup. (One factory's foremen pasted the links into every
// worker's brief as a shell line, and a worker without them crashed its tests.)
describe("lane.sh worktree: a worker's worktree gets what a lane's clone gets", () => {
  const d = w.at("worker-tree");
  const wt = (cwd: string) => cmd(path.join(cwd, "factory/lane.sh"), ["worktree"], { cwd, env: w.env });
  let r: ReturnType<typeof wt>;
  test("run in a worktree, it prints the checkout it's a worktree of", () => {
    git("worktree", "add", "-q", "-b", "unit/worker", d, "origin/main");
    r = wt(d);
    assert.equal(r.stdout, `${F}\n`);
  });
  test("  its work/ is the machine's one work/", () => {
    assert.equal(fs.readlinkSync(path.join(d, "work")), path.join(F, "work"));
    assert.equal(readOr(path.join(d, "work/x")), "data\n");
  });
  test("  its .env is the checkout's", () => { assert.equal(fs.readlinkSync(path.join(d, ".env")), path.join(F, ".env")); });
  test("  its recipes are the checkout's copy of the skill", () => { assert.equal(fs.readlinkSync(path.join(d, ".tracker/skill")), fs.readlinkSync(path.join(F, ".tracker/skill"))); });
  test("  factory/lane-setup ran in it", () => { assert.equal(readOr(path.join(d, "setup.ran")), `${d}\n`); });
  test("  the links are never committed", () => { assert.deepEqual(w.git(d, "status", "--porcelain").split("\n").filter((l) => /work|\.env/.test(l)), []); });
  test("a work/ folder the worktree filled itself is left as it is", () => {
    fs.rmSync(path.join(d, "work")); fs.mkdirSync(path.join(d, "work")); fs.writeFileSync(path.join(d, "work/own"), "mine\n");
    has(wt(d).stderr, "left as it is");
    assert.equal(readOr(path.join(d, "work/own")), "mine\n");
  });
  test("in the checkout itself there's nothing to link (exit 2)", () => {
    const o = wt(F);
    assert.equal(o.code, 2);
    has(o.stderr, "isn't a git worktree of the factory's checkout");
  });
  test("  and its work/ is still its own folder", () => { assert.ok(fs.lstatSync(path.join(F, "work")).isDirectory()); });
});

// The machines table's private part (docs/machines.private.md, gitignored): linked into a new
// clone like .env, and into an older clone at its next start.
describe("the private machines file: linked into each lane's clone", () => {
  const pf = path.join(F, "docs/machines.private.md");
  test("a new clone links it to the checkout's", () => {
    fs.mkdirSync(path.dirname(pf), { recursive: true });
    fs.writeFileSync(pf, "| Machine | Lanes |\n|---|---|\n| tern | 2 |\n");
    laneDir("4");
    assert.equal(fs.readlinkSync(path.join(`${F}-lane4`, "docs/machines.private.md")), pf);
  });
  test("  a clone made before the file was gets it at its next start", () => {
    assert.ok(!fs.existsSync(path.join(`${F}-lane2`, "docs/machines.private.md")));
    laneDir("2");
    assert.equal(fs.readlinkSync(path.join(`${F}-lane2`, "docs/machines.private.md")), pf);
  });
  test("  never committed", () => { assert.ok(excluded(`${F}-lane2`).includes("/docs/machines.private.md")); });
  test("  a file of the lane's own there is left as it is", () => {
    const own = path.join(`${F}-lane3`, "docs/machines.private.md");
    fs.mkdirSync(path.dirname(own), { recursive: true });
    fs.writeFileSync(own, "mine\n");
    laneDir("3");
    assert.equal(readOr(own), "mine\n");
  });
  // A factory that tracks work/ in git: its clones keep their own work/, and the private
  // machines file's link still stays out of git (a commit of it would publish the checkout's path).
  test("with work/ tracked in git, a new clone still links it", () => {
    git("add", "-f", "work/x"); land("work tracked");
    laneDir("5");
    assert.ok(fs.lstatSync(path.join(`${F}-lane5`, "work")).isDirectory());
    assert.equal(fs.readlinkSync(path.join(`${F}-lane5`, "docs/machines.private.md")), pf);
  });
  test("  and git doesn't see it", () => {
    assert.ok(excluded(`${F}-lane5`).includes("/docs/machines.private.md"));
    assert.ok(!w.git(`${F}-lane5`, "status", "--porcelain").includes("machines.private"));
  });
});

// Without an origin, lane 1 is the checkout itself, and there's no second lane.
describe("without an origin", () => {
  const n = w.at("noorigin");
  fs.mkdirSync(n); w.git(n, "init", "-q"); fs.cpSync(path.join(F, "factory"), path.join(n, "factory"), { recursive: true, verbatimSymlinks: true });
  test("without an origin, lane 1 is the checkout", () => { assert.equal(chomp(laneDir("1", n).stdout), n); });
  test("  and lane 2 can't be made", () => { assert.equal(laneDir("2", n).code, 2); });
});
