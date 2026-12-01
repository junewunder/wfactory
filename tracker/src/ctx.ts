// Who is running the tracker, where, and on what: worked out from the environment, the
// working directory and the command, once per command (setContext). The commands read it
// from here, so the loop can call them in-process with an environment of its own.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync, type SpawnSyncOptionsWithStringEncoding } from "node:child_process";
import { list } from "./text.ts";
import { hasStateAt, hasStateCloneAt, STATE_CLONE } from "./store.ts";
import { netGit, reachesRemote } from "./net.ts";

export interface Ctx {
  env: NodeJS.ProcessEnv;
  cwd: string;
  cmd: string | undefined;
  TAG: string;
  HOST: string;
  ACTOR: string;
  // The repo: the nearest folder up with a tracker (its own tracker/, or its clone of the
  // state), else the git checkout the working directory is in, else the working directory.
  ROOT: string;
  CDIR: string;
  MAIN: string;
  // The branch of origin that holds the state (store.ts).
  STATE: string;
  // Shared state: origin's URL when the repo has one (the state is origin's STATE branch,
  // store.ts), else null.
  ORIGIN: string | null;
  // The checkout whose tracker/ is the state (.tracker/state with an origin, else ROOT), and
  // that tracker/. store.ts alone knows what's in it.
  SDIR: string;
  TDIR: string;
  // What each machine can do (docs/machines.md), and this one (FACTORY_CAPS overrides it).
  MCAPS: Map<string, Set<string>>;
  // Each machine's heavy-job slots (the Heavy column), where it gives a number.
  MHEAVY: Map<string, number>;
  CAPS: Set<string> | null;
  STALE_MS: number;
  BEAT_MS: number;
  LAST_CALL: boolean;
  // Asked once per command: locks other lanes hold, busy resources, main's newest code commit.
  heldCache: Map<string, boolean>;
  resCache: Map<string, boolean>;
  codeHead?: string | null;
}

// git, with a bound on the commands that reach origin (net.ts): the pushes run inside the lock.
export const git = (args: string[], opts: Partial<SpawnSyncOptionsWithStringEncoding> = {}) => {
  const env = opts.env ?? ctx.env;
  if (!reachesRemote(args)) return spawnSync("git", args, { encoding: "utf8", ...opts, env });
  return netGit(args, { encoding: "utf8", ...opts, env }, 180);
};

// A checkout of a factory with an origin has no tracker/ of its own (the state is a branch of
// origin), and a new clone of one has no clone of the state yet: its root is the checkout's.
// The search stops there, so a worktree kept inside another checkout is its own root, never
// the checkout around it.
function findRoot(cwd: string, env: NodeJS.ProcessEnv) {
  const g = spawnSync("git", ["-C", cwd, "rev-parse", "--show-toplevel"], { encoding: "utf8", env, stdio: ["ignore", "pipe", "ignore"] });
  const top = g.status === 0 ? g.stdout.trim() : "";
  const real = (p: string) => { try { return fs.realpathSync(p); } catch { return p; } };
  let d = cwd;
  for (;;) {
    if (hasStateAt(d) || hasStateCloneAt(d) || (top && real(d) === top)) return d;
    const up = path.dirname(d);
    if (up === d) return cwd;
    d = up;
  }
}

// What each machine can do: docs/machines.md, the Lanes table's "Can" column
// (FACTORY_CAPS overrides this machine's). A unit with `caps` goes only to a
// machine that has all of them; one no machine can do isn't waited for. A row in
// docs/machines.private.md (gitignored, beside it) takes the committed row's place,
// as the runtime reads them (runtime/src/machines.ts).
function machineCaps(root: string, heavy = new Map<string, number>()) {
  const out = new Map<string, Set<string>>();
  for (const f of ["machines.md", "machines.private.md"]) {
    let text = ""; try { text = fs.readFileSync(path.join(root, "docs", f), "utf8"); } catch { continue; }
    for (const [name, can, h] of capRows(text)) {
      out.set(name, new Set(/^(—|-|none|)$/.test(can) ? [] : list(can)));
      if (/^[1-9][0-9]*$/.test(h)) heavy.set(name, Number(h)); else heavy.delete(name);
    }
  }
  return out;
}

// One machines file's rows: each machine's name, Can and Heavy.
function capRows(text: string): [string, string, string][] {
  const rows: [string, string, string][] = [];
  // (Under "## Lanes" if the file has that section, so another table above it isn't read.)
  const lanes = text.split("\n").findIndex((l) => /^## Lanes\s*$/i.test(l));
  let head: string[] | null = null;
  for (const line of text.split("\n").slice(Math.max(0, lanes))) {
    if (!/^\s*\|/.test(line)) { if (head && rows.length) break; continue; }
    const cells = line.split("|").slice(1, -1).map((c) => c.replace(/`/g, "").trim());
    // (By the header's names, any case and any order, as the runtime reads it: runtime/src/machines.ts.)
    if (!head) { if (cells.some((c) => c.toLowerCase() === "machine")) head = cells.map((c) => c.toLowerCase()); continue; }
    if (cells.every((c) => /^:?-*:?$/.test(c))) continue;
    const at = (col: string) => head!.includes(col) ? cells[head!.indexOf(col)] ?? "" : "";
    rows.push([at("machine"), at("can"), at("heavy")]);
  }
  return rows;
}

// The session's tag: FACTORY_TAG, else the Claude session's first 8 characters, else "manual"; in
// a git worktree, with the worktree's name after it. A sweep's or a sprint's workers are
// subagents of the foreman's session, each in a worktree of its own, and with the session's tag
// alone they were all one session to the tracker: `busy --live` didn't show them each other's
// groups, and a second claim of a unit one of them had wasn't refused (#39).
function sessionTag(env: NodeJS.ProcessEnv, root: string) {
  if (env.FACTORY_TAG) return env.FACTORY_TAG;
  const tag = (env.CLAUDE_CODE_SESSION_ID || "").slice(0, 8) || "manual", wt = worktreeName(root);
  return wt ? `${tag}-${wt}` : tag;
}
// A git worktree's name (its folder under the checkout's .git/worktrees/, one per worktree), or
// null for a checkout or a clone (their .git is a folder). The .git is the first from the root up
// (a factory's root may be a folder inside its repo).
function worktreeName(root: string) {
  let gitdir = "";
  for (let d = root; ; d = path.dirname(d)) {
    let st: fs.Stats | undefined;
    try { st = fs.statSync(path.join(d, ".git")); } catch {}
    if (st?.isDirectory()) return null;
    if (st) { try { gitdir = /^gitdir:\s*(.+?)\s*$/m.exec(fs.readFileSync(path.join(d, ".git"), "utf8"))?.[1] ?? ""; } catch {} break; }
    if (path.dirname(d) === d) return null;
  }
  return /[\\/]worktrees[\\/][^\\/]+[\\/]?$/.test(gitdir) ? path.basename(gitdir).replace(/[^A-Za-z0-9._-]+/g, "-").slice(0, 40) : null;
}

export function makeContext(env: NodeJS.ProcessEnv = process.env, cmd: string | undefined = undefined, cwd: string = process.cwd()): Ctx {
  const ROOT = findRoot(cwd, env);
  const TAG = sessionTag(env, ROOT);
  const HOST = env.FACTORY_HOST || os.hostname().split(".")[0];
  const ACTOR = env.FACTORY_ACTOR || (env.FACTORY_TAG ? "loop" : "session");
  const CDIR = path.join(ROOT, ".tracker");
  const MAIN = env.FACTORY_MAIN || "main";
  const STATE = env.FACTORY_STATE_BRANCH || "tracker-state";
  const ORIGIN = env.FACTORY_STATE === "local" || ["init", "merge-json", "memory"].includes(cmd ?? "")
    ? null : (git(["-C", ROOT, "remote", "get-url", "origin"], { env }).stdout || "").trim() || null;
  const SDIR = ORIGIN ? path.join(ROOT, STATE_CLONE) : ROOT;
  const TDIR = path.join(SDIR, "tracker");
  const MHEAVY = new Map<string, number>();
  const MCAPS = machineCaps(ROOT, MHEAVY);
  return {
    env, cwd, cmd, TAG, HOST, ACTOR, ROOT, CDIR, MAIN, STATE, ORIGIN, SDIR, TDIR,
    MCAPS, MHEAVY,
    CAPS: env.FACTORY_CAPS !== undefined ? new Set(list(env.FACTORY_CAPS)) : MCAPS.get(HOST) || (MCAPS.size ? new Set() : null),
    STALE_MS: Number(env.FACTORY_LEASE_STALE ?? 1800) * 1000,
    BEAT_MS: Number(env.FACTORY_LEASE_BEAT ?? 600) * 1000,
    LAST_CALL: env.FACTORY_LAST_CALL === "1",
    heldCache: new Map(),
    resCache: new Map(),
  };
}

// The context the running command sees: main.ts (or a caller in-process) sets it first.
export let ctx: Ctx = null as unknown as Ctx;
export function setContext(c: Ctx) { ctx = c; }
