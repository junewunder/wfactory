// The machines file's Lanes table, read by its header's names (machines.ts): its columns in any
// order, and a column it lacks read as empty (the scripts' default) with one warning. Run:
// node --test runtime/test/
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { machineGet, machineRows, rowFile } from "../src/machines.ts";
import { copyPrivate } from "../src/fleet-ctx.ts";
import { budget } from "../src/heavy.ts";

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "machines-"));
test.after(() => fs.rmSync(dir, { recursive: true, force: true }));
const write = (name: string, text: string) => { const f = path.join(dir, name); fs.writeFileSync(f, text); return f; };

// The columns shuffled, and no Heavy column.
const shuffled = write("shuffled.md", `# Machines

## Lanes

| GPU | Can | machine | Cache | Lanes | ssh | Reserve | Checkout | Takes |
|:---|---|---|---|---|---|---|---|---:|
| 2G | gpu | wren | 100G | 3 | wren.lan | 5G | ~/f | pinned |
| 0 | — | tern | — | 1 | tern | 3G | ~/g | any |

## wren
`);

// console.error's lines while f runs.
function stderr(f: () => void) {
  const was = console.error, said: string[] = [];
  console.error = (...a: unknown[]) => { said.push(a.join(" ")); };
  try { f(); } finally { console.error = was; }
  return said;
}

test("a table with its columns in another order reads every value right, Heavy giving its default and one warning", () => {
  let rows: string[][] = [];
  const said = stderr(() => { rows = machineRows(shuffled); machineRows(shuffled); machineGet("wren", "heavy", shuffled); });
  assert.deepEqual(rows, [
    ["wren", "wren.lan", "3", "pinned", "~/f", "gpu", "100G", "", "5G", "2G"],
    ["tern", "tern", "1", "any", "~/g", "—", "—", "", "3G", "0"],
  ]);
  assert.equal(machineGet("wren", "takes", shuffled), "pinned");
  assert.equal(machineGet("wren", "can", shuffled), "gpu");
  assert.equal(machineGet("wren", "checkout", shuffled), "~/f");
  assert.equal(machineGet("wren", "heavy", shuffled), "");
  assert.equal(machineGet("nobody", "lanes", shuffled), undefined);
  assert.equal(said.length, 1, said.join("\n"));
  assert.match(said[0], /no Heavy column; every machine gets its default \(1\)/);
});

test("the heavy-job budget reads its columns by name", () => {
  process.env.MACHINES_FILE = shuffled;
  let b: ReturnType<typeof budget>;
  try { b = budget({ ...process.env, FACTORY_HOST: "wren" }); } finally { delete process.env.MACHINES_FILE; }
  assert.equal(b.desk, 5 * 1024 ** 3);
  assert.equal(b.gpu, 2 * 1024 ** 3);
});

// `machines get` (and the bash machine_get it backs), by a column's name or its old number.
const main = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "main.mjs");
const get = (...a: string[]) => spawnSync(process.execPath, [main, "machines", "get", ...a], { encoding: "utf8", env: { ...process.env, MACHINES_FILE: shuffled } });

test("machines get <name> <column> and, still, <name> <n>", () => {
  assert.equal(get("wren", "Heavy").stdout, "\n");
  assert.equal(get("wren", "Takes").stdout, "pinned\n");
  assert.equal(get("wren", "gpu").stdout, "2G\n");
  assert.equal(get("wren", "4").stdout, "pinned\n");
  assert.equal(get("wren", "2").stdout, "wren.lan\n");
  const bad = get("wren", "Colour");
  assert.equal(bad.status, 2);
  assert.match(bad.stderr, /no column Colour/);
});

test("a table above the Lanes table with a Machine column isn't read in its place", () => {
  const f = write("above.md", `# Machines

## Accounts

| Name | Machine |
|---|---|
| x | ghost |

## Lanes

| Machine | ssh | Lanes | Takes | Checkout | Can | Cache | Heavy | Reserve | GPU |
|---|---|---|---|---|---|---|---|---|---|
| wren | wren | 2 | any | ~/f | — | — | 1 | 3G | 0 |
`);
  let rows: string[][] = [];
  const said = stderr(() => { rows = machineRows(f); });
  assert.deepEqual(rows, [["wren", "wren", "2", "any", "~/f", "—", "—", "1", "3G", "0"]]);
  assert.deepEqual(said, []);
});

test("a Lanes table without a Machine column: no machines, and a warning", () => {
  const f = write("nameless.md", "## Lanes\n\n| Host | ssh | Lanes |\n|---|---|---|\n| wren | wren | 1 |\n");
  let rows: string[][] = [];
  const said = stderr(() => { rows = machineRows(f); });
  assert.deepEqual(rows, []);
  assert.equal(said.length, 1);
  assert.match(said[0], /no Machine column/);
});

// The private part (docs/machines.private.md beside docs/machines.md, gitignored): a public
// factory's machines kept out of git.
test("a private file's row takes the committed one's place, and its other rows come after", () => {
  const sub = fs.mkdtempSync(path.join(dir, "private-"));
  const f = path.join(sub, "machines.md"), pf = path.join(sub, "machines.private.md");
  const head = "## Lanes\n\n| Machine | ssh | Lanes | Takes | Checkout |\n|---|---|---|---|---|\n";
  fs.writeFileSync(f, `${head}| wren | wren | 1 | any | ~/f |\n| tern | tern | 1 | any | ~/f |\n`);
  let before: string[][] = [];
  stderr(() => { before = machineRows(f); });
  fs.writeFileSync(pf, `# Private\n\n${head}| heron | heron.lan | 2 | pinned | ~/g |\n| tern | tern.lan | 4 | any | ~/h |\n`);
  let rows: string[][] = [];
  const said = stderr(() => { rows = machineRows(f); });
  assert.deepEqual(rows.map((r) => r.slice(0, 5)), [
    ["wren", "wren", "1", "any", "~/f"],
    ["tern", "tern.lan", "4", "any", "~/h"],
    ["heron", "heron.lan", "2", "pinned", "~/g"],
  ]);
  assert.equal(machineGet("heron", "takes", f), "pinned");
  assert.equal(rowFile("tern", f), pf);
  assert.equal(rowFile("wren", f), f);
  // Each file warns of its own missing columns, once.
  assert.equal(said.filter((l) => l.includes(pf)).length, 5, said.join("\n"));
  // Without the private file, the committed rows as they were.
  fs.rmSync(pf);
  assert.deepEqual(machineRows(f), before);
  // A private file with only sections (no table) adds no rows and no warning.
  fs.writeFileSync(pf, "# Private\n\n## hoard\n\nThe store.\n");
  assert.deepEqual(stderr(() => { assert.deepEqual(machineRows(f), before); }).filter((l) => l.includes(pf)), []);
});

// fleet start's copy of the private file to another machine's checkout, over ssh's stdin: an ssh
// that runs the command here, in a checkout of its own, and exits 255 at once, reading nothing,
// for the address "nowhere".
function fakeSsh() {
  const sub = fs.mkdtempSync(path.join(dir, "copy-"));
  const bin = path.join(sub, "bin"), there = path.join(sub, "there");
  fs.mkdirSync(bin); fs.mkdirSync(there);
  // ssh [-o x]... <addr> <command>: the command, run by sh here.
  fs.writeFileSync(path.join(bin, "ssh"), '#!/bin/sh\nwhile [ "$1" = -o ]; do shift 2; done\n[ "$1" = nowhere ] && exit 255\nshift\nexec sh -c "$1"\n', { mode: 0o755 });
  return { sub, there, env: { ...process.env, PATH: `${bin}:${process.env.PATH}` } };
}

test("copyPrivate writes the other checkout's private file, and leaves it alone when it's the same", () => {
  const { sub, there, env } = fakeSsh();
  const pf = path.join(there, "docs/machines.private.md");
  assert.equal(copyPrivate("tern", there, "rows\n", env), "copied");
  assert.equal(fs.readFileSync(pf, "utf8"), "rows\n");
  assert.equal(copyPrivate("tern", there, "rows\n", env), "same");
  assert.equal(copyPrivate("tern", there, "new rows\n", env), "copied");
  assert.equal(fs.readFileSync(pf, "utf8"), "new rows\n");
  assert.deepEqual(fs.readdirSync(path.dirname(pf)), ["machines.private.md"]);
  assert.equal(copyPrivate("nowhere", there, "x\n", env), "unreachable");
  assert.match(copyPrivate("tern", path.join(sub, "missing"), "x\n", env), /missing|No such/);
});

// An ssh that's gone before it reads its stdin (it can't reach the machine, or the command failed
// first) breaks the pipe the rows go down. Rows far past a pipe's buffer make that happen every
// time: what copyPrivate says still comes from ssh's exit status and stderr, not the broken pipe.
test("copyPrivate says unreachable, or why the command failed, when ssh didn't read the rows", () => {
  const { sub, env } = fakeSsh();
  const rows = "| m | m | 1 | any | ~/f |\n".repeat(64 * 1024);   // 1.5 MB
  assert.equal(copyPrivate("nowhere", sub, rows, env), "unreachable");
  assert.match(copyPrivate("tern", path.join(sub, "missing"), rows, env), /missing|No such/);
});
