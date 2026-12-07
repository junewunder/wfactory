// The tracker CLI end to end: what a lane is offered on this machine: resources and hosts, wait
// or stop when nothing's workable, the locks lanes on one machine share, units on branches, a
// lane's own units, and busy groups. Run: node --test tracker/test/
import { after, describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { spawn } from "node:child_process";
import { trackerRepo, has, hasnt, until } from "../../test/lib/index.ts";

const f = trackerRepo("repo", { FACTORY_TAG: "worker1", FACTORY_EVIDENCE_MIN: "0" });
const { t, ok, setup } = f;
setup(["init", "--title", "Test port"]);

// A lock another lane holds: flock in a process group of its own, holding it until released.
function hold(file: string): Promise<() => void> {
  return new Promise((resolve, reject) => {
    const p = spawn("flock", ["-o", file, "sh", "-c", "echo held; exec sleep 600"], { detached: true, stdio: ["ignore", "pipe", "ignore"] });
    p.on("error", reject);
    p.stdout.on("data", (d) => { if (String(d).includes("held")) resolve(() => { try { process.kill(-p.pid!, "SIGKILL"); } catch { /* gone */ } }); });
  });
}
// Whether a group is a word of `tracker busy`'s output.
const busyHas = (out: string, g: string) => out.split(/\s+/).includes(g);

describe("resources and hosts", () => {
  test("busy resource reported", () => {
    f.edit("tracker/project.json", (p) => { p.resources = { editor: { title: "the level editor", free: { cmd: "test ! -e busy" } } }; });
    setup(["add-group", "pipe", "--title", "Pipeline"]);
    setup(["add-unit", "pipe/gui", "--title", "Click through the editor", "--uses", "editor"]);
    f.write("busy", "");
    has(ok(["status"]), "Waiting for a resource: 1 unit (the level editor)");
  });
  test("free resource is workable", () => {
    fs.rmSync(f.at("busy"));
    has(ok(["next"]), "Click through the editor");
  });
  test("other machine's unit skipped", () => {
    setup(["edit", "pipe/gui", "--host", "otherbox"]);
    has(t(["next"], {}, { merged: true }).stdout, "for another machine");
  });
  // --skip-uses: units using those resources aren't taken (the loop keeps them free for CI), and
  // count as moving, so a lane waits for them instead of stopping.
  test("next --skip-uses skips units using it, and says wait", () => {
    setup(["edit", "pipe/gui", "--host", "none"]);
    setup(["add-group", "edq", "--title", "Editor queue"]); setup(["add-unit", "edq/one", "--title", "Needs the editor", "--uses", "editor"]);
    const out = t(["next", "--group", "edq", "--skip-uses", "editor", "--json"]).stdout;
    const j = JSON.parse(out);
    assert.equal([j.code, j.wait].join(","), "1,true", out);
  });
  test("saying why", () => { has(t(["next", "--group", "edq", "--skip-uses", "editor", "--json"]).stdout, "1 unit using the level editor, which this lane keeps free for CI"); });
  test("other resources don't hold it back", () => {
    has(ok(["next", "--group", "edq", "--skip-uses", "desk,other", "--json"]), '"id":"edq/one"');
  });
  after(() => {
    setup(["drop", "edq/one", "--why", "test"]);
    // As in the bash suite, where it was dropped before the next section: nothing else workable.
    setup(["drop", "pipe/gui", "--why", "not needed"]);
  });
});

// --skip-groups (the loop's last call): units of those groups aren't taken, and count as moving
// only while the group's CI is running, due or stale; then the lane stops.
describe("next --skip-groups holds back a group's units while its CI may still run", () => {
  test("a group whose CI is stale: held back, and wait", () => {
    f.edit("tracker/project.json", (p) => { p.ci = { steps: { lc: { cmd: "true" } } }; });
    setup(["add-group", "skg", "--title", "Skip test", "--ci", "lc"]);
    setup(["add-unit", "skg/one", "--title", "Skip one"]); setup(["done", "skg/one", "--evidence", "x"]);
    setup(["add-unit", "skg/two", "--title", "Skip two"]);
    const out = t(["next", "--group", "skg", "--skip-groups", "skg", "--json"]).stdout, j = JSON.parse(out);
    assert.equal([j.code, j.wait].join(","), "1,true", out);
  });
  test("saying why", () => { has(t(["next", "--group", "skg", "--skip-groups", "skg", "--json"]).stdout, "1 unit of Skip test or on its data, held back"); });
  test("without it, the unit is offered", () => { has(ok(["next", "--group", "skg", "--json"]), '"id":"skg/two"'); });
  test("its CI passed, and the rest waits on the owner: exit 3, no wait, and the stop says so", () => {
    setup(["add-unit", "skg/q", "--title", "Skip question"]);
    setup(["ask", "--title", "Is a held-back group allowed a gate before its CI?", "--context", "x", "--option", "a|A|x", "--option", "b|B|y", "--default", "a", "--blocks", "skg/q"]);
    setup(["ci-start", "skg", "--force"]); setup(["ci-pass", "skg", "--evidence", "x"]);
    const r = t(["next", "--group", "skg", "--skip-groups", "skg", "--json"]), j = JSON.parse(r.stdout);
    assert.equal([r.code, j.wait].join(","), "3,false", r.stdout);
    has(r.stdout, "1 unit waiting on you");
  });
  test("one waiting for a busy resource, its CI passed: held back, no wait", () => {
    setup(["edit", "skg/two", "--uses", "editor"]);
    f.write("busy", "");
    const r = t(["next", "--group", "skg", "--skip-groups", "skg", "--json"]), j = JSON.parse(r.stdout);
    fs.rmSync(f.at("busy"));
    assert.equal(j.wait, false, r.stdout);
    has(r.stdout, "1 unit of Skip test or on its data, held back");
  });
  after(() => { for (const u of ["skg/two", "skg/q"]) setup(["drop", u, "--why", "test"]); });
});

describe("nothing to do: wait while other work moves, stop when only the owner is left", () => {
  test("nothing here but another machine's unit: wait", () => {
    setup(["add-group", "wt", "--title", "Waiting test"]);
    setup(["add-unit", "wt/elsewhere", "--title", "Done on another box", "--host", "otherbox"]);
    setup(["add-unit", "wt/q", "--title", "Needs the owner"]);
    setup(["ask", "--title", "Which way should the waiting test go?", "--context", "x", "--option", "a|A|x", "--option", "b|B|y", "--default", "a", "--blocks", "wt/q"]);
    has(t(["next", "--json"]).stdout, '"wait":true');
  });
  test("with exit 1, not 3", () => { assert.equal(t(["next"]).code, 1); });
  test("only the owner's question left: exit 3", () => {
    setup(["drop", "wt/elsewhere", "--why", "test"]);
    assert.equal(t(["next"]).code, 3);
  });
  test("and no wait", () => {
    has(t(["next", "--json"]).stdout, '"wait":false');
  });
  after(() => {
    setup(["drop", "wt/q", "--why", "test"]);
    setup(["withdraw", f.json("tracker/questions.json").questions.at(-1).id, "--why", "test"]);
  });
});

describe("lanes on one machine: a unit or resource another lane holds is skipped", () => {
  const LOCKS = path.join(f.top, "locks");
  const L = { FACTORY_LOCKS: LOCKS };
  let release7 = () => {}, release8 = () => {};
  after(() => { release7(); release8(); });
  test("a unit another lane holds is skipped", async () => {
    fs.mkdirSync(LOCKS);
    setup(["add-unit", "wt/one", "--title", "Lane test one"], L);
    setup(["add-unit", "wt/two", "--title", "Lane test two", "--uses", "editor"], L);
    release7 = await hold(path.join(LOCKS, "unit-wt__one.lock"));
    has(ok(["next"], L), "Lane test two");
  });
  test("and a held resource is busy, so wait", async () => {
    release8 = await hold(path.join(LOCKS, "res-editor.lock"));
    has(t(["next", "--json"], L).stdout, '"wait":true');
  });
  test("an interrupted unit whose resource is held waits too", () => {
    f.edit("tracker/groups/wt.json", (g) => {
      g.units.find((u: { id: string }) => u.id === "wt/two").record = { state: "claimed", by: "dead", host: "testhost", pid: 999999, start: "1", at: "2026-10-10T00:00:00Z" };
    });
    has(t(["next", "--json"], L).stdout, '"wait":true');
  });
  test("locks released: the interrupted unit goes first", () => {
    release7(); release8();
    has(ok(["next"], L), "Lane test two");
  });
  test("but not with --skip-uses for its resource (last call)", () => { has(ok(["next", "--skip-uses", "editor"], L), "Lane test one"); });
  test("locks released: back to the first", () => {
    setup(["reopen", "wt/two"], L);
    has(ok(["next"], L), "Lane test one");
  });
  after(() => {
    setup(["drop", "wt/one", "--why", "test"]); setup(["drop", "wt/two", "--why", "test"]);
  });
});

describe("a resource each lane has its own of (per: lane): one lane holding it doesn't make it busy for another", () => {
  const LOCKS = path.join(f.top, "locks-per");
  const lane = (n: number) => ({ FACTORY_LOCKS: LOCKS, FACTORY_LANE: `testhost/${n}` });
  let release = () => {};
  after(() => { release(); });
  test("lane 1 holding its game leaves lane 2's free", async () => {
    fs.mkdirSync(LOCKS);
    f.edit("tracker/project.json", (p) => { p.resources = { ...p.resources, game: { title: "the test game", per: "lane" } }; });
    setup(["add-group", "pl", "--title", "Per-lane"], lane(1));
    setup(["add-unit", "pl/one", "--title", "Per-lane test one", "--uses", "game"], lane(1));
    release = await hold(path.join(LOCKS, "res-game@1.lock"));
    has(ok(["next"], lane(2)), "Per-lane test one");
  });
  test("  and busy for lane 1 itself", () => { has(t(["next", "--json"], lane(1)).stdout, '"wait":true'); });
  test("  the machine-wide lock doesn't hold it", async () => {
    release();
    release = await hold(path.join(LOCKS, "res-game.lock"));
    has(ok(["next"], lane(1)), "Per-lane test one");
  });
  after(() => { setup(["drop", "pl/one", "--why", "test"]); });
});

describe("branches: done on a branch is \"merging\" until the loop says it's on main", () => {
  const B = { FACTORY_BRANCHES: "1", FACTORY_TAG: "brtag" };
  test("a claim on a branch records it", () => {
    setup(["add-group", "br", "--title", "Branches"]);
    setup(["add-unit", "br/one", "--title", "Branch unit one"]);
    setup(["add-unit", "br/two", "--title", "Branch unit two", "--needs", "br/one"]);
    ok(["claim", "br/one"], B);
    has(ok(["state", "br/one", "--branch"]), "unit/br/one");
  });
  test("done on a branch shows as merging", () => {
    ok(["done", "br/one", "--evidence", "on the branch"], B);
    has(ok(["state", "br/one"]), "merging");
  });
  // The landing review reads the card of a merging unit: without its Evidence it went hunting
  // and sent good units back for "no evidence" (one factory, Nov 2026).
  test("and its card shows the evidence, for the landing review", () => { has(ok(["show", "br/one"]), "Evidence: on the branch"); });
  test("and what needs it waits", () => { has(ok(["show", "br/two"]), "can't start until Branch unit one (br/one)"); });
  test("merged: done", () => {
    ok(["merged", "--branch", "unit/br/one"]);
    has(ok(["state", "br/one"]), "done");
  });
  test("and what needs it is ready", () => { has(ok(["state", "br/two"]), "ready"); });
});

describe("landing: the lane that worked a unit lands it while it lives; then any lane may, one at a time", () => {
  // Lane 1's loop, alive until killed; this test's own process is the lane asking (FACTORY_PID).
  const lane1 = spawn("sleep", ["600"], { stdio: "ignore" });
  const L1 = { FACTORY_BRANCHES: "1", FACTORY_TAG: "l1", FACTORY_PID: String(lane1.pid), FACTORY_ACTOR: "loop" };
  const rec = () => f.json(path.join(ok(["dir"]).trim().replace(f.dir + "/", ""), "groups/ld.json")).units.find((u: any) => u.id === "ld/one").record;
  after(() => { lane1.kill("SIGKILL"); });
  test("done on a branch: the lane that worked it holds its landing", () => {
    setup(["add-group", "ld", "--title", "Landing"]);
    setup(["add-unit", "ld/one", "--title", "Landing unit one"]);
    ok(["claim", "ld/one"], L1);
    ok(["done", "ld/one", "--evidence", "on the branch"], L1);
    assert.equal(rec().landing?.pid, lane1.pid);
  });
  test("  no other lane is offered it while that lane lives", () => { assert.equal(ok(["landing"]), ""); });
  test("  nor once it's pushed (origin's copy is the finished one), while that lane lives", () => {
    ok(["settle", "ld/one", "--pushed"], L1);
    assert.equal(ok(["landing"]), "");
  });
  test("  nor can take it", () => {
    const r = t(["landing", "claim", "unit/ld/one"]);
    assert.equal(r.code, 1);
    has(r.stdout, "unit/ld/one is being landed by session l1 on testhost");
  });
  test("  the lane that holds it can", () => { ok(["landing", "claim", "unit/ld/one"], L1); });
  test("once that lane is gone, any lane is offered it", async () => {
    lane1.kill("SIGKILL");
    await until(() => ok(["landing"]) !== "", "lane 1 is gone");
    assert.equal(ok(["landing"]), "unit/ld/one\tld/one\tLanding unit one\n");
  });
  test("  and takes it", () => {
    ok(["landing", "claim", "unit/ld/one"], { FACTORY_TAG: "l2" });
    assert.equal(rec().landing?.pid, process.pid);
  });
  test("  and then no other lane can", () => {
    const r = t(["landing", "claim", "unit/ld/one"], { FACTORY_TAG: "l3", FACTORY_PID: "1" });
    assert.equal(r.code, 1);
    has(r.stdout, "being landed by session l2");
  });
  test("merged: the landing claim goes with the branch", () => {
    ok(["merged", "--branch", "unit/ld/one"]);
    assert.equal(rec().landing, undefined);
    assert.equal(ok(["landing"]), "");
  });
  test("a branch with nothing waiting to merge needs no claim", () => { ok(["landing", "claim", "unit/ld/none"]); });
  test("one worked on another machine is never offered here, nor taken", () => {
    setup(["add-unit", "ld/away", "--title", "Landing unit away"]);
    ok(["claim", "ld/away"], { ...L1, FACTORY_HOST: "otherbox", FACTORY_PID: "1" });
    ok(["done", "ld/away", "--evidence", "on the branch"], { ...L1, FACTORY_HOST: "otherbox", FACTORY_PID: "1" });
    ok(["settle", "ld/away", "--pushed"], { FACTORY_HOST: "otherbox" });
    assert.equal(ok(["landing"], { FACTORY_LEASE_STALE: "0" }), "");
    const r = t(["landing", "claim", "unit/ld/away"], { FACTORY_LEASE_STALE: "0" });
    assert.equal(r.code, 1);
    has(r.stdout, "was worked on otherbox");
  });
});

describe("a unit filed for one lane is offered to that lane only", () => {
  test("another lane isn't offered a lane's unit", () => {
    setup(["add-group", "merge", "--title", "Merges"]);
    setup(["add-unit", "merge/x", "--title", "Merge main on box lane 1", "--lane", "box/1"]);
    hasnt(t(["next", "--json", "--group", "merge"], { FACTORY_LANE: "box/2" }).stdout, "merge/x");
  });
  test("its own lane is", () => {
    has(t(["next", "--json", "--group", "merge"], { FACTORY_LANE: "box/1" }).stdout, "merge/x");
  });
  after(() => {
    setup(["drop", "merge/x", "--why", "test"]);
  });
});

describe("the slow-check tag shows on the card", () => {
  test("a slow check says so on the card", () => {
    setup(["edit", "br/two", "--tags", "slow-check"]);
    has(ok(["show", "br/two"]), "Its own check is slow");
  });
});

describe("busy: groups with outputs on this machine that aren't on main yet (lanes there share work/)", () => {
  let out = "";
  test("busy: a unit in progress here", () => {
    for (const g of ["qa", "qb", "qc"]) { setup(["add-group", g, "--title", `Busy ${g}`]); setup(["add-unit", `${g}/a`, "--title", "Busy unit"]); }
    setup(["claim", "qa/a"], { FACTORY_TAG: "lane1" });
    setup(["claim", "qb/a"], { FACTORY_HOST: "elsewhere", FACTORY_TAG: "far" });
    setup(["claim", "qc/a"], { FACTORY_BRANCHES: "1", FACTORY_TAG: "lane2" });
    setup(["done", "qc/a", "--evidence", "on its branch"], { FACTORY_BRANCHES: "1", FACTORY_TAG: "lane2" });
    out = ok(["busy"], { FACTORY_TAG: "other" });
    assert.ok(busyHas(out, "qa"), `busy: ${out}`);
  });
  test("not one claimed on another machine", () => { assert.ok(!busyHas(out, "qb"), `busy: ${out}`); });
  test("a unit finished here whose branch isn't on main yet", () => { assert.ok(busyHas(out, "qc"), `busy: ${out}`); });
  test("never the caller's own unit", () => { const o = ok(["busy"], { FACTORY_TAG: "lane1" }); assert.ok(!busyHas(o, "qa"), `busy: ${o}`); });
  test("nor --except's", () => { const o = ok(["busy", "--except", "qc/a"], { FACTORY_TAG: "other" }); assert.ok(!busyHas(o, "qc"), `busy: ${o}`); });
  test("once its branch is on main, not busy", () => {
    setup(["merged", "--branch", "unit/qc/a"]);
    const o = ok(["busy"], { FACTORY_TAG: "other" });
    assert.ok(!busyHas(o, "qc"), `busy: ${o}`);
  });
  // a unit that works in another group's data makes that group busy too
  test("a unit working in another group's data: its own group", () => {
    for (const g of ["qa", "qb", "qc"]) setup(["drop", `${g}/a`, "--why", "test"]);
    f.edit("tracker/project.json", (p) => { p.store = { remote: "/nowhere" }; });
    setup(["add-group", "qd", "--title", "Busy qd", "--data", "mod=1"]); setup(["add-group", "qe", "--title", "Busy qe"]);
    setup(["add-unit", "qe/a", "--title", "Busy unit", "--data", "qd"]);
    f.edit("tracker/groups/qe.json", (g) => { g.units[0].record = { state: "claimed", by: "lane1", host: "testhost", at: new Date().toISOString().replace(/\.\d+Z$/, "Z") }; });
    out = ok(["busy"], { FACTORY_TAG: "other" });
    assert.ok(busyHas(out, "qe"), `busy: ${out}`);
  });
  test("and the data's group", () => {
    assert.ok(busyHas(out, "qd"), `busy: ${out}`);
  });
  after(() => {
    setup(["drop", "qe/a", "--why", "test"]); setup(["edit", "qe/a", "--data", "default"]); setup(["edit-group", "qd", "--data", "none"]);
    f.edit("tracker/project.json", (p) => { delete p.store; });
  });
});

describe("add-group --host, edit-group --needs", () => {
  test("add-group --host pins the group", () => {
    ok(["add-group", "hg", "--title", "Pinned group", "--host", "otherbox"]);
    assert.equal(f.json("tracker/groups/hg.json").host, "otherbox");
  });
  test("its units run on that machine", () => {
    setup(["add-unit", "hg/a", "--title", "Pinned unit"]);
    has(ok(["show", "hg/a"]), "Machine: otherbox");
  });
  test("status <group> says so", () => { has(ok(["status", "hg"]), "[runs on otherbox]"); });
  test("and aren't offered here", () => { has(t(["next", "--group", "hg"], {}, { merged: true }).stdout, "1 unit for another machine"); });
  test("edit-group --needs sets the group's needs", () => {
    setup(["add-group", "hn", "--title", "Needs group"]); setup(["add-unit", "hn/a", "--title", "Waits for the pin"]);
    ok(["edit-group", "hn", "--needs", "hg/a"]);
    assert.equal(JSON.stringify(f.json("tracker/groups/hn.json").needs), '["hg/a"]');
  });
  test("every unit of the group waits for them", () => { has(ok(["show", "hn/a"]), "can't start until Pinned unit (hg/a) is done"); });
  test("an unknown unit is refused", () => { assert.equal(t(["edit-group", "hn", "--needs", "hg/nope"]).code, 2); });
  test("done or dropped, they're met", () => {
    setup(["drop", "hg/a", "--why", "test"]);
    has(ok(["state", "hn/a"]), "ready");
  });
  after(() => {
    setup(["drop", "hn/a", "--why", "test"]);
  });
});

describe("review-fix: the loop's review asks for fixes; back to ready on the branch, stuck the second time", () => {
  const B = { FACTORY_BRANCHES: "1", FACTORY_TAG: "rvtag" };
  const long = "x.ts:1: " + "the reason is long ".repeat(30);
  test("a unit done on a branch, its review asking for fixes: ready again", () => {
    setup(["add-group", "rv", "--title", "Reviews"]);
    setup(["add-unit", "rv/one", "--title", "Reviewed unit one"]);
    ok(["claim", "rv/one"], B);
    ok(["done", "rv/one", "--evidence", "on the branch"], B);
    has(ok(["review-fix", "unit/rv/one", "--findings", `- ${long}`], { FACTORY_ACTOR: "loop" }), "Reviewed unit one (rv/one) → ready, on its branch");
    assert.equal(ok(["state", "rv/one"]), "ready\n");
  });
  test("  the findings whole on its card, and a note within a note's length", () => {
    const card = ok(["show", "rv/one"]);
    has(card, "The loop's review asked for these fixes before it lands");
    has(card, long.trim());
    const note = card.split("\n").find((l) => l.includes("The loop's review asked for fixes before landing"))!;
    assert.ok(note && note.length < 340, note);
  });
  test("  a second time: stuck, for the overseer", () => {
    ok(["claim", "rv/one"], B);
    ok(["done", "rv/one", "--evidence", "on the branch"], B);
    has(ok(["review-fix", "unit/rv/one", "--findings", "- still wrong"]), "→ stuck");
    has(ok(["state", "rv/one"]), "stuck");
    has(ok(["show", "rv/one"]), "asked for fixes a second time");
  });
  test("  reopened by hand: two more rounds", () => {
    ok(["reopen", "rv/one"]);
    ok(["claim", "rv/one"], B);
    ok(["done", "rv/one", "--evidence", "on the branch"], B);
    has(ok(["review-fix", "unit/rv/one", "--findings", "- once more"]), "→ ready");
  });
  test("  landed: what it asked for goes with the branch, and the count starts afresh", () => {
    ok(["claim", "rv/one"], B);
    ok(["done", "rv/one", "--evidence", "on the branch"], B);
    ok(["merged", "--branch", "unit/rv/one"]);
    hasnt(ok(["show", "rv/one"]), "The loop's review asked for these fixes");
    ok(["reopen", "rv/one"]);
    ok(["claim", "rv/one"], B);
    ok(["done", "rv/one", "--evidence", "on the branch"], B);
    has(ok(["review-fix", "unit/rv/one", "--findings", "- a new round"]), "→ ready");
  });
  test("a merge unit's branch: the unit whose work it is goes back, and the merge unit is done with it", () => {
    setup(["add-unit", "rv/two", "--title", "Reviewed unit two"]);
    ok(["claim", "rv/two"], B);
    ok(["done", "rv/two", "--evidence", "on the branch"], B);
    t(["add-group", "merge", "--title", "Merges"]);   // (an earlier test may have made it)
    setup(["add-unit", "merge/m", "--title", "Merge main on a lane", "--branch", "unit/rv/two"]);
    ok(["claim", "merge/m"], B);
    ok(["done", "merge/m", "--evidence", "merged"], B);
    assert.equal(ok(["state", "merge/m"]), "merging\n");
    ok(["review-fix", "unit/rv/two", "--findings", "- fix it"]);
    assert.equal(ok(["state", "rv/two"]), "ready\n");
    assert.equal(ok(["state", "merge/m"]), "done\n");
  });
  test("nothing waiting to merge on the branch: refused", () => {
    assert.notEqual(t(["review-fix", "unit/rv/none", "--findings", "- x"]).code, 0);
  });
  // Nov 2026: a second review of a branch read it from the top and sent it back for what the
  // first, on the same card and diff, hadn't asked. The loop narrows a later review to the fixes
  // asked and what changed since, so the tracker keeps what the earlier one read.
  const read = (id: string) => ok(["state", id, "--sent-back"]).trim();
  test("what the review read when it sent a unit back (state --sent-back): the branch's commit and the Evidence", () => {
    setup(["add-unit", "rv/three", "--title", "Reviewed unit three"]);
    assert.equal(read("rv/three"), "", "never sent back: nothing");
    ok(["claim", "rv/three"], B);
    ok(["done", "rv/three", "--evidence", "ran the soak on three of five"], B);
    assert.equal(read("rv/three"), "", "done, not reviewed yet");
    ok(["review-fix", "unit/rv/three", "--findings", "- two were left out", "--change", "c1", "--commit", "abc1234"]);
    assert.deepEqual(JSON.parse(read("rv/three")), { commit: "abc1234", evidence: "ran the soak on three of five" });
  });
  test("  still that review's once the unit is done again, with new Evidence", () => {
    ok(["claim", "rv/three"], B);
    ok(["done", "rv/three", "--evidence", "ran the other two; rest as before"], B);
    assert.deepEqual(JSON.parse(read("rv/three")), { commit: "abc1234", evidence: "ran the soak on three of five" });
  });
  test("  a second send-back: the later review's", () => {
    ok(["review-fix", "unit/rv/three", "--findings", "- and one more", "--change", "c2", "--commit", "def5678"]);
    assert.deepEqual(JSON.parse(read("rv/three")), { commit: "def5678", evidence: "ran the other two; rest as before" });
  });
  test("  kept when the overseer reopens it, as its findings are", () => {
    ok(["reopen", "rv/three"]);
    assert.equal(JSON.parse(read("rv/three")).commit, "def5678");
  });
  test("  a send-back that didn't say which commit: nothing", () => {
    ok(["claim", "rv/three"], B);
    ok(["done", "rv/three", "--evidence", "all five ran, each with its result"], B);
    ok(["review-fix", "unit/rv/three", "--findings", "- unnamed", "--change", "c3"]);
    assert.equal(read("rv/three"), "");
  });
  test("  findings too long to keep whole: nothing, so the next review isn't held to a cut list", () => {
    ok(["reopen", "rv/three"]);
    ok(["claim", "rv/three"], B);
    ok(["done", "rv/three", "--evidence", "all five ran, each with its result"], B);
    ok(["review-fix", "unit/rv/three", "--findings", `- ${"a long finding ".repeat(300)}`, "--commit", "9999aaa"]);
    assert.equal(read("rv/three"), "");
  });
  test("  the Evidence then reads as a card prints it: titles for the units it names", () => {
    ok(["reopen", "rv/three"]);
    ok(["claim", "rv/three"], B);
    ok(["done", "rv/three", "--evidence", "the rest is {unit:rv/one}'s, as its card says"], B);
    ok(["review-fix", "unit/rv/three", "--findings", "- named", "--commit", "8888bbb"]);
    assert.equal(JSON.parse(read("rv/three")).evidence, "the rest is Reviewed unit one (rv/one)'s, as its card says");
  });
  test("  landed: nothing", () => {
    ok(["reopen", "rv/three"]);
    ok(["claim", "rv/three"], B);
    ok(["done", "rv/three", "--evidence", "all five ran, each with its result"], B);
    ok(["review-fix", "unit/rv/three", "--findings", "- again", "--commit", "0123abc"]);
    ok(["reopen", "rv/three"]);
    ok(["claim", "rv/three"], B);
    ok(["done", "rv/three", "--evidence", "all five ran, each with its result"], B);
    assert.equal(JSON.parse(read("rv/three")).commit, "0123abc");
    ok(["merged", "--branch", "unit/rv/three"]);
    assert.equal(read("rv/three"), "");
  });
});

// 22 Nov: the overseer reopened units the review sent back twice without weighing the findings
// against the evidence (which the stuck record no longer had), so good units went round again.
describe("overrule: a unit the review sent back twice, the findings not holding, lands unreviewed", () => {
  const B = { FACTORY_BRANCHES: "1", FACTORY_TAG: "ortag" };
  const OV = { FACTORY_ACTOR: "oversee" };
  const why = "the strip folder the review said was missing is in work/logs/look, 9 frames";
  test("sent back twice: stuck, and its card keeps the evidence it was sent back with", () => {
    setup(["add-group", "or", "--title", "Overrules"]);
    setup(["add-unit", "or/one", "--title", "Overruled unit one"]);
    for (const k of [1, 2]) {
      ok(["claim", "or/one"], B);
      ok(["done", "or/one", "--evidence", `strips in work/logs/look/381-strip, round ${k}`], B);
      ok(["review-fix", "unit/or/one", "--findings", "- work/logs/look/381-strip doesn't exist", "--change", `c${k}`]);
    }
    has(ok(["state", "or/one"]), "stuck");
    has(ok(["show", "or/one"]), "The Evidence the review sent back (unit/or/one");
    has(ok(["show", "or/one"]), "strips in work/logs/look/381-strip, round 2");
  });
  test("  a why too short, or a unit the review didn't leave stuck: refused", () => {
    assert.notEqual(t(["overrule", "or/one", "--why", "wrong"], OV).code, 0);
    setup(["add-unit", "or/two", "--title", "Overruled unit two"]);
    assert.notEqual(t(["overrule", "or/two", "--why", why], OV).code, 0);
  });
  test("  overruled: merging on its branch, as recorded, and the loop hears why", () => {
    has(ok(["overrule", "or/one", "--why", why], OV), "Overruled unit one (or/one) → merging");
    assert.equal(ok(["state", "or/one"]), "merging\n");
    assert.equal(ok(["state", "or/one", "--branch"]), "unit/or/one\n");
    assert.equal(ok(["state", "or/one", "--overruled"]), `c2\t${why}\n`, "the change the review sent back, and why");
    const card = ok(["show", "or/one"]);
    has(card, "Evidence: strips in work/logs/look/381-strip, round 2");
    has(card, "The overseer overruled the loop's review");
  });
  test("  a lane on its machine can land it", () => { has(ok(["landing"], B), "unit/or/one\tor/one"); });
  test("  done again on the branch (a check failed, more work): the overrule goes with the old record", () => {
    ok(["claim", "or/one"], B);
    ok(["done", "or/one", "--evidence", "more work on the same branch, round 3"], B);
    assert.equal(ok(["state", "or/one"]), "merging\n");
    assert.equal(ok(["state", "or/one", "--overruled"]), "\n");
    hasnt(ok(["show", "or/one"]), "The overseer overruled");
  });
  test("  reopened: the overrule and the evidence sent back go", () => {
    for (const k of [3, 4]) {
      if (k === 4) { ok(["claim", "or/one"], B); ok(["done", "or/one", "--evidence", "strips again, round 4 of the work"], B); }
      ok(["review-fix", "unit/or/one", "--findings", "- still", "--change", `c${k}`]);
    }
    has(ok(["state", "or/one"]), "stuck");
    ok(["overrule", "or/one", "--why", why], OV);
    ok(["reopen", "or/one"]);
    assert.equal(ok(["state", "or/one", "--overruled"]), "\n");
    ok(["block", "or/one", "--why", "stuck on something else entirely"]);
    hasnt(ok(["show", "or/one"]), "The Evidence the review sent back");
  });
  test("  a review that didn't say which change: refused", () => {
    setup(["add-unit", "or/three", "--title", "Overruled unit three"]);
    for (let k = 0; k < 2; k++) { ok(["claim", "or/three"], B); ok(["done", "or/three", "--evidence", "on the branch, as it was"], B); ok(["review-fix", "unit/or/three", "--findings", "- x"]); }
    assert.notEqual(t(["overrule", "or/three", "--why", why], OV).code, 0);
  });
});

describe("review-none: the loop's review gave no verdict three times; stuck, for the overseer", () => {
  const B = { FACTORY_BRANCHES: "1", FACTORY_TAG: "rntag" };
  test("a unit done on a branch whose review gave no verdict three times: stuck", () => {
    setup(["add-group", "rn", "--title", "No verdicts"]);
    setup(["add-unit", "rn/one", "--title", "Unreviewable unit"]);
    ok(["claim", "rn/one"], B);
    ok(["done", "rn/one", "--evidence", "on the branch"], B);
    has(ok(["review-none", "unit/rn/one", "--why", "its review ran over 30 minutes"], { FACTORY_ACTOR: "loop" }), "Unreviewable unit (rn/one) → stuck (the loop's review gave no verdict 3 times)");
    assert.equal(ok(["state", "rn/one"]), "stuck\n");
  });
  test("  its card says why, in plain words, with the last try's why", () => {
    has(ok(["show", "rn/one"]), "the loop's review gave no verdict 3 times, so it waits for the overseer: its review ran over 30 minutes");
  });
  test("  not waiting to merge any more", () => {
    assert.notEqual(t(["review-none", "unit/rn/one", "--why", "x"]).code, 0);
  });
  test("  reopened by the overseer: ready, on its branch", () => {
    ok(["reopen", "rn/one"]);
    assert.equal(ok(["state", "rn/one"]), "ready\n");
  });
  test("a merge unit's branch: the unit whose work it is is stuck, and the merge unit is done with it", () => {
    setup(["add-unit", "rn/two", "--title", "Unreviewable unit two"]);
    ok(["claim", "rn/two"], B);
    ok(["done", "rn/two", "--evidence", "on the branch"], B);
    t(["add-group", "merge", "--title", "Merges"]);   // (an earlier test may have made it)
    setup(["add-unit", "merge/rn", "--title", "Merge main on a lane", "--branch", "unit/rn/two"]);
    ok(["claim", "merge/rn"], B);
    ok(["done", "merge/rn", "--evidence", "merged"], B);
    ok(["review-none", "unit/rn/two", "--why", "the review session failed (exit 1)"]);
    assert.equal(ok(["state", "rn/two"]), "stuck\n");
    assert.equal(ok(["state", "merge/rn"]), "done\n");
  });
  test("no --why: refused", () => {
    assert.equal(t(["review-none", "unit/rn/two"]).code, 2);
  });
});

// A sweep's or a sprint's worker: a session outside the loop, on a branch its foreman merges.
// (Without the branch on its claim, its unit read as done from the moment it was recorded, with
// its PR still open, and what needed it was offered.)
describe("claim --branch: a unit worked outside the loop on a branch someone merges later", () => {
  const W = { FACTORY_TAG: "sweeper" };
  let was = "";
  after(() => { f.git("checkout", "-q", was); });
  test("on main it's refused: nothing there waits to merge", () => {
    was = f.git("branch", "--show-current");
    setup(["add-group", "sw", "--title", "Sweep"]);
    setup(["add-unit", "sw/one", "--title", "Sweep unit one"]);
    setup(["add-unit", "sw/two", "--title", "Sweep unit two", "--needs", "sw/one"]);
    setup(["add-unit", "sw/three", "--title", "Sweep unit three"]);
    const r = t(["claim", "sw/one", "--branch"], { ...W, FACTORY_MAIN: was }, { merged: true });
    assert.equal(r.code, 2);
    has(r.stdout, `this checkout is on ${was}`);
  });
  test("  and the unit isn't claimed", () => { has(ok(["state", "sw/one"]), "ready"); });
  test("on a branch, the claim records the branch the checkout is on", () => {
    f.git("checkout", "-q", "-b", "sweep/one");
    has(ok(["claim", "sw/one", "--branch"], W), "on sweep/one");
    assert.equal(ok(["state", "sw/one", "--branch"]).trim(), "sweep/one");
  });
  test("recorded done, it's merging, not done", () => {
    ok(["done", "sw/one", "--evidence", "its tests pass on the branch"], W);
    assert.equal(ok(["state", "sw/one"]).trim(), "merging");
  });
  test("  and what needs it waits", () => { has(ok(["show", "sw/two"]), "can't start until Sweep unit one (sw/one)"); });
  test("a branch can be named, before the unit or after", () => {
    ok(["claim", "sw/three", "--branch", "sweep/named"], W);
    assert.equal(ok(["state", "sw/three", "--branch"]).trim(), "sweep/named");
    ok(["unclaim", "sw/three", "--unstarted"], W);
    ok(["claim", "--branch", "sw/three"], W);
    assert.equal(ok(["state", "sw/three", "--branch"]).trim(), "sweep/one");
  });
  test("merged --branch, by whoever merged it: done, and what needs it is ready", () => {
    ok(["merged", "--branch", "sweep/one"]);
    assert.equal(ok(["state", "sw/one"]).trim(), "done");
    assert.equal(ok(["state", "sw/two"]).trim(), "ready");
  });
  test("a claim without --branch records none, as before", () => {
    ok(["claim", "sw/two"], W);
    assert.equal(ok(["state", "sw/two", "--branch"]).trim(), "");
  });
});

describe("lanes off / on: the lanes held off while work is done by hand in their place", () => {
  test("not held off: it says so, and --why says nothing", () => {
    has(ok(["lanes"]), "the lanes aren't held off");
    assert.equal(ok(["lanes", "--why"]), "");
    assert.equal(ok(["lanes", "--json"]).trim(), "null");
  });
  test("off needs --for (exit 2)", () => { assert.equal(t(["lanes", "off"]).code, 2); });
  test("  and a --were it can read (exit 2)", () => { assert.equal(t(["lanes", "off", "--for", "a sweep", "--were", "laptop two"]).code, 2); });
  test("  neither held them off", () => { assert.equal(ok(["lanes", "--why"]), ""); });
  test("off: held off, for what, and how it ends", () => {
    const o = ok(["lanes", "off", "--for", "a sweep of shared code", "--were", "laptop 2 1900000000", "--were", "desk 1"]);
    has(o, "the lanes are held off for a sweep of shared code");
    has(o, "`just fleet on` lifts it");
  });
  test("  --why gives that line", () => { has(ok(["lanes", "--why"]), "the lanes are held off for a sweep of shared code"); });
  test("  the record keeps the lanes that ran, and until when", () => {
    assert.deepEqual(JSON.parse(ok(["lanes", "--json"])).were, [{ machine: "laptop", lanes: 2, until: 1900000000 }, { machine: "desk", lanes: 1 }]);
  });
  test("  and the log says it", () => { has(ok(["log", "-n", "5"]), "the lanes are held off for a sweep of shared code"); });
  test("  and so does status", () => { has(ok(["status"]), "Lanes: held off for a sweep of shared code"); });
  test("a second off keeps the first's record", () => {
    has(ok(["lanes", "off", "--for", "a sprint", "--were", "other 4"]), "already so: the lanes are held off for a sweep of shared code");
    assert.equal(JSON.parse(ok(["lanes", "--json"])).were.length, 2);
  });
  test("on: the lanes may start again", () => {
    has(ok(["lanes", "on"]), "the lanes may start again (they were held off for a sweep of shared code");
    assert.equal(ok(["lanes", "--why"]), "");
    hasnt(ok(["status"]), "Lanes:");
  });
  test("  and a second on says they weren't held off", () => { has(ok(["lanes", "on"]), "the lanes weren't held off"); });
  test("lint passes with a hold in project.json", () => {
    ok(["lanes", "off", "--for", "a sweep"]);
    const r = t(["lint", "--broken"], {}, { merged: true });
    ok(["lanes", "on"]);
    assert.equal(r.code, 0, r.stdout);
  });
});
