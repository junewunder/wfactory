// fleet wait: until a lane stops, news comes or the time runs out, then what it found. With
// --check, at once, for a timer's wake: whether this overseer's wait runs (then that's all it
// says), else what changed since its last check, and to start a wait.
import fs from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";
import { spawnSync } from "node:child_process";
import { epoch, expandHome, hm, lockHeld, tryLock, ymdHm } from "./sys.ts";
import type { LaneAsk, MachineAsk, MachineSeen } from "./daemon.ts";
import { QUIET_MINUTES, beat, beatOf, dur, stake } from "./fleet-beat.ts";
import { state } from "./fleet-lanes.ts";
import { cat, chomp, firstQuestions, gb, lines, say } from "./fleet-util.ts";
import { FOLD_MINUTES, foldFile, folds, readFold, woke, writeFold } from "./fleet-fold.ts";
import type { Fleet, Lane } from "./fleet-ctx.ts";

// What a check left for the next one: each lane's job and event count, keyed as `key` below.
// A wait leaves it too, so a check after a wait doesn't tell again what the wait told, and
// attach leaves the first (fleet-journal.ts), so the first check counts from the attach.
export interface Checked { at: string; lanes: Record<string, { running: boolean; count: number }> }
export const checkFile = (as: string) => `runs/.check-${(as || "-").replace(/[^A-Za-z0-9._-]/g, "_")}.json`;
export const laneKey = (l: Lane) => `${l.m}\t${l.n}\t${l.d}`;
const safe = (as: string) => (as || "-").replace(/[^A-Za-z0-9._-]/g, "_");
// When a timer's check last came for this overseer (epoch seconds), which a quiet wait reads.
const tickFile = (as: string) => `runs/.tick-${safe(as)}`;
// A wait this long past its time (seconds) hasn't returned and won't: a check ends it.
const OVERDUE = 600;
// The lock a wait (or a check) holds while it runs, which says who holds it (below).
const lockOf = (as: string) => `runs/.wait-${safe(as)}.lock`;

// What `fleet attach` says last: whether a wait for this overseer runs (a check is no wait), and
// if none does, the command that starts one.
export function waitLine(as: string): string {
  const again = `just fleet wait --as ${as}`;
  const held = lockHeld(lockOf(as));
  const [pid = "?", since = "?", until = ""] = held ? chomp(cat(lockOf(as))).split(" ") : [];
  // Past its time and not back (as a check finds it, above): it hangs, and a check ends it.
  const due = Number(until) || 0;
  if (held && due && epoch() > due + OVERDUE) return `the wait for overseer ${as} (pid ${pid}, since ${since}) was due back by ${hm(new Date(due * 1000))} and hasn't returned: end it with \`just fleet wait --check --as ${as}\`, then start one in the background: ${again}`;
  if (held && until !== "check") return `a wait for overseer ${as} is running (pid ${pid}, since ${since}): it wakes you, so don't start another`;
  return `no wait is running for overseer ${as}: once you've read the above, start one in the background: ${again}`;
}

// fleet wait [--minutes N | --check] [--as <id>].
export async function wait(f: Fleet, args: string[]): Promise<number> {
  const { env, ME, note, watchOn, tier, onlyTier, service, laneState, MEM_FILE, allLanes, floorOf, told, tell } = f;
  let mins = "", as = "", check = false;
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--check") check = true;
    else if (args[i] === "--minutes") mins = args[++i] ?? "";
    else if (args[i] === "--as") as = args[++i] ?? "";
  }
  if (mins && !/^[0-9]+(\.[0-9]+)?$/.test(mins)) { console.error(`fleet: --minutes needs a number (got '${mins}')`); return 2; }
  if (check && mins) { console.error("fleet: --check doesn't wait, so it takes no --minutes"); return 2; }
  // One wait per overseer: a second would wake it twice, and outlive what it was for.
  fs.mkdirSync("runs", { recursive: true });
  const lockFile = lockOf(as);
  const who = as ? `overseer ${as}` : "this overseer";
  const again = `just fleet wait${as ? ` --as ${as}` : ""}`;
  let held = tryLock(lockFile), ended = "";
  // The lock's holder says who it is: its pid, when it started, and "check" or (a wait, once it
  // knows) when it returns at the latest.
  if (held === null) {
    const [pid = "?", since = "?", until = ""] = chomp(cat(lockFile)).split(" ");
    if (!check || until === "check") {
      console.error(`fleet: a ${until === "check" ? "check" : "wait"} for ${who} is already running (pid ${pid}, since ${since}): ${until === "check" ? "it's over in a moment, so try again then" : `it wakes you when it returns, so don't start another. If it's a stray, end it first (kill ${pid})`}.`);
      return 2;
    }
    // A timer's check that finds the wait running: the wait has the lanes and wakes the overseer
    // for anything, so this says so and no more (no lane is read). It notes that a timer came,
    // which keeps a quiet wait from waking the overseer beside it (below).
    fs.writeFileSync(tickFile(as), `${epoch()}\n`);
    const due = Number(until) || 0;
    if (!due || epoch() <= due + OVERDUE) {
      say(`watching: the wait for ${who} is running (pid ${pid}, since ${since}${due ? `, back by ${hm(new Date(due * 1000))} at the latest` : ""}) and wakes you as soon as anything happens. Nothing to do: end your turn, and post nothing.`);
      return 0;
    }
    // Past its time and not back: it hangs, and nobody watches the lanes. Ended here; what
    // happened meanwhile is read below, as for a wait that died.
    try { process.kill(Number(pid), "SIGTERM"); } catch {}
    for (let i = 0; i < 50 && held === null; i++) { await sleep(100); held = tryLock(lockFile); }
    if (held === null) {
      say(`the wait for ${who} (pid ${pid}) was due back by ${hm(new Date(due * 1000))} and hasn't returned, and it couldn't be ended: end it (kill -9 ${pid}), then start one in the background: ${again}`);
      return 0;
    }
    ended = `the wait for ${who} (pid ${pid}) was due back by ${hm(new Date(due * 1000))} and hadn't returned: ended`;
  } else if (check) fs.writeFileSync(tickFile(as), `${epoch()}\n`);
  const since = hm();
  fs.ftruncateSync(held, 0); fs.writeSync(held, `${process.pid} ${since}${check ? " check" : ""}\n`);
  const every = Number(env.FACTORY_WAIT_EVERY) > 0 ? Number(env.FACTORY_WAIT_EVERY) : 60;
  const L = allLanes();
  const key = laneKey;
  const ask = (l: Lane): LaneAsk => ({ unit: service(l.d), dir: l.m === ME ? expandHome(l.d, env) : l.d });
  // What each machine's memory said at the last wait (runs/.fleet-memory): the newest kill
  // already told, and whether it was already under the floor (told once, until it recovers).
  let memSeen: Record<string, { since: number; low: boolean }> = {};
  try { memSeen = JSON.parse(cat(MEM_FILE)) ?? {}; } catch {}
  // The questions already told (every lane logs each one: fleet-util.ts, firstQuestions).
  const toldQs = told();
  const t0 = epoch();
  const ms = [...new Set(L.map((l) => l.m))];
  for (const m of ms) memSeen[m] ??= { since: t0, low: false };
  const mAsk = (m: string): MachineAsk => ({ since: memSeen[m].since, floor: floorOf(m), low: memSeen[m].low });
  // "-": not reachable yet; its count is taken at the first look that reaches it, so old
  // events aren't news.
  const was = new Map<string, boolean>(), seen = new Map<string, number | "-">(), gone = new Map<string, boolean>();
  const deadlines: number[] = [];
  const ac = new AbortController();
  const stopped: string[] = [], news: string[] = [];
  let later = 0, replaced: { id: string; host: string; at: string } | null = null;
  // Repeats (fleet-fold.ts): news of a kind from a machine that woke this overseer within the
  // window is counted, not news. A check doesn't fold: the timer has woken the overseer already.
  // (FACTORY_WAIT_FOLD: the window in minutes, 0 for none, for tests.)
  const FOLD_FILE = foldFile(as), fold = readFold(FOLD_FILE);
  const win = (env.FACTORY_WAIT_FOLD !== undefined && Number(env.FACTORY_WAIT_FOLD) >= 0 ? Number(env.FACTORY_WAIT_FOLD) : FOLD_MINUTES) * 60;
  const wake = (l: string) => { if (check || !folds(fold, l, epoch(), win)) news.push(l); };
  // What a machine's answer says of its memory: kills since the last told, and falling under
  // the floor, as event lines (date, machine, lane "-", kind, message), by tier.
  const machineNews = (m: string, x: MachineSeen | undefined) => {
    if (!x) return;
    const put = (at: number, kind: string, text: string) => {
      const l = [ymdHm(new Date(at * 1000)), m, "-", kind, text].join("\t");
      if (tier(kind) === "wake") wake(l); else later++;
      note(as, `${kind} on ${m}: ${text}`);
    };
    for (const k of x.ooms ?? []) {
      if (k.at < memSeen[m].since) continue;
      put(k.at, "oom", `the kernel killed ${k.task || "a process"} (pid ${k.pid}${k.rss ? `, holding ${gb(k.rss)}` : ""})${k.unit ? ` in ${k.unit}` : ""}: ${k.machine ? "the machine ran out of memory" : "it reached its unit's memory cap"}`);
      memSeen[m].since = Math.max(memSeen[m].since, k.at + 1);
    }
    if (x.avail !== null && x.avail !== undefined) {
      const floor = floorOf(m);
      if (x.avail < floor && !memSeen[m].low) { put(epoch(), "memory-low", `${m} has ${gb(x.avail)} of memory available, under its ${gb(floor)} reserve (docs/machines.md, Reserve and GPU)`); memSeen[m].low = true; }
      else if (x.avail >= floor + 2 ** 29) memSeen[m].low = false;
    }
  };
  // A lane's look, as the watch below reads it: its stop (checked with the service manager once
  // more before it's news; not with `stops` false) and its events since `s`. True when the daemon
  // took it for stopped but the service manager still runs it.
  const take = (l: Lane, s: number | "-", now: { running: boolean; count: number; fresh?: string }, stops = true) => {
    const k = key(l);
    let unsure = false;
    gone.set(k, false);
    if (!now.running && stops) { if (laneState(l.m, l.d) === "stopped") { stopped.push(`${l.m}/lane${l.n}`); was.set(k, false); } else unsure = true; }
    if (s === "-" || now.count < s) { seen.set(k, now.count); return unsure; }
    if (now.count > s) {
      // A question another lane already logged isn't news, nor for the summary.
      const fresh = firstQuestions(lines(now.fresh ?? ""), toldQs).join("\n");
      onlyTier("wake", fresh).forEach(wake);
      later += onlyTier("summary", fresh).length;
    }
    seen.set(k, now.count);
    return unsure;
  };
  const CHECK_FILE = checkFile(as);
  let last: Checked = { at: "", lanes: {} };
  try { last = { ...last, ...JSON.parse(cat(CHECK_FILE)) }; } catch {}
  // A check: each lane the last check saw, as a watch that ends at once (its events since then,
  // and a stop); each lane it didn't, a first look, counted from now.
  if (check) await Promise.all(ms.map(async (m) => {
    const ls = L.filter((l) => l.m === m);
    const old = ls.filter((l) => last.lanes[key(l)]), first = ls.filter((l) => !last.lanes[key(l)]);
    let machineAsked = false;
    if (old.length) {
      for (const l of old) { was.set(key(l), last.lanes[key(l)].running); seen.set(key(l), last.lanes[key(l)].count); }
      const r = await watchOn(m, { op: "watch", lanes: old.map(ask), seen: old.map((l) => last.lanes[key(l)]), until: 1, machine: mAsk(m) }, ac.signal);
      machineAsked = true;
      if (!r) for (const l of old) gone.set(key(l), true);
      else {
        old.forEach((l, i) => {
          const before = last.lanes[key(l)];
          const now = r.lanes[i];
          // A lane that wasn't running at the last check (one started again since): its events,
          // but no stop.
          if (!before.running) { take(l, before.count, now, false); was.set(key(l), now.running); return; }
          if (take(l, before.count, now)) was.set(key(l), true);
        });
        machineNews(m, r.machine);
      }
    }
    if (first.length) {
      const r = await watchOn(m, { op: "look", lanes: first.map(ask), ...(machineAsked ? {} : { machine: mAsk(m) }) }, ac.signal);
      first.forEach((l, i) => {
        was.set(key(l), r ? r.lanes[i].running : true); seen.set(key(l), r ? r.lanes[i].count : "-");
        if (!r) gone.set(key(l), true);
      });
      if (!machineAsked) machineNews(m, r?.machine);
    }
  }));
  if (!check) await Promise.all(ms.map(async (m) => {
    const ls = L.filter((l) => l.m === m);
    const r = await watchOn(m, { op: "look", lanes: ls.map(ask), machine: mAsk(m) }, ac.signal);
    // A machine ssh can't reach may well be running: watched until it answers.
    ls.forEach((l, i) => {
      was.set(key(l), r ? r.lanes[i].running : true); seen.set(key(l), r ? r.lanes[i].count : "-");
      const dl = r?.lanes[i].deadline;
      if (r?.lanes[i].running && dl) deadlines.push(dl);
    });
    machineNews(m, r?.machine);
  }));
  // How long: what was asked, else 30 minutes while anything is at stake and QUIET_MINUTES when nothing
  // is (every machine answers, nothing waits on the owner, every running lane is busy, memory
  // is above the floor, no lane is within the hour of its stop time).
  let atStake = "", quiet = 0;
  if (!mins && !check) {
    const b = beatOf(f);
    atStake = stake({ news: news.length, away: b.away.length, forYou: b.forYou, waiting: b.waiting, low: b.low.length, deadlines, now: t0 });
    // (FACTORY_WAIT_QUIET: the quiet time in minutes, for tests.)
    if (!atStake) quiet = (Number(env.FACTORY_WAIT_QUIET) > 0 ? Number(env.FACTORY_WAIT_QUIET) : QUIET_MINUTES) * 60;
    mins = atStake ? "30" : String(quiet / 60);
  }
  let end = check ? t0 : t0 + Math.floor(Number(mins) * 60);
  // A quiet wait's time is there to wake the overseer inside the hour its prompt cache lives. Where
  // a timer checks in (the tick file above), the timer's wake did that, so the wait watches on
  // until the same length after that check-in and 3 minutes (58 in all, so the next check-in comes
  // first, and a timer that died still leaves a wake inside the hour), and no longer than twice
  // its time in all: a background command is stopped at two hours.
  const over = () => {
    if (epoch() < end) return false;
    if (!quiet) return true;
    const tick = Number(chomp(cat(tickFile(as)))) || 0;
    const e = Math.min(t0 + 2 * quiet, tick + quiet + Math.ceil(quiet / 18));
    if (e <= end) return true;
    end = e;
    return epoch() >= end;
  };
  if (!check) { fs.ftruncateSync(held, 0); fs.writeSync(held, `${process.pid} ${since} ${quiet ? t0 + 2 * quiet : end}\n`); }
  const nap = async (s: number) => { try { await sleep(s * 1000, undefined, { signal: ac.signal }); } catch {} };
  // Each machine's daemon is asked to answer once one of its lanes stops or logs an event, or
  // the machine has news; one that can't be reached is asked again every FACTORY_WAIT_EVERY
  // seconds.
  const machineWatch = async (m: string) => {
    while (!ac.signal.aborted && !over() && !news.length) {
      const ls = L.filter((l) => l.m === m && was.get(key(l)));
      const first = ls.some((l) => seen.get(key(l)) === "-");
      const r = await watchOn(m, first ? { op: "look", lanes: ls.map(ask), machine: mAsk(m) }
        : { op: "watch", lanes: ls.map(ask), seen: ls.map((l) => ({ running: true, count: seen.get(key(l)) as number })), until: end, machine: mAsk(m) }, ac.signal);
      if (ac.signal.aborted) return;
      if (!r) { for (const l of ls) gone.set(key(l), true); await nap(every); continue; }
      let unsure = false;
      ls.forEach((l, i) => { if (take(l, seen.get(key(l))!, r.lanes[i])) unsure = true; });
      machineNews(m, r.machine);
      if (stopped.length || news.length) ac.abort();
      // A first look, or one that found only summary events: watch on at once. (The time
      // runs out at the end; nothing to wait for between.) A lane the daemon took for
      // stopped that the service manager still runs is watched on after a pause.
      else if (unsure) await nap(Math.min(every, 5));
    }
  };
  // The overseer that waits (--as): a newer one attached (fleet attach) replaces it.
  const overseerWatch = async () => {
    if (!as) return;
    while (!ac.signal.aborted && !over()) {
      const r = spawnSync("factory/tracker", ["overseer", "--json"], { env, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
      try { const o = JSON.parse(r.stdout); if (o && o.id && o.id !== as) { replaced = o; ac.abort(); return; } } catch {}
      await nap(every);
    }
  };
  if (check) {
    // Once: has a newer overseer attached?
    if (as) {
      const r = spawnSync("factory/tracker", ["overseer", "--json"], { env, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
      try { const o = JSON.parse(r.stdout); if (o && o.id && o.id !== as) replaced = o; } catch {}
    }
  } else {
    if (news.length) ac.abort();
    // Until something wakes it, or the time runs out (with no lane running, that's all).
    const timer = (async () => { while (!ac.signal.aborted && !over()) await nap(Math.max(1, end - epoch())); ac.abort(); })();
    await Promise.all([...ms.map(machineWatch), overseerWatch()]);
    await timer;
  }
  // What the next check counts from; a lane no machine answered for keeps what it had.
  const next: Checked = { at: hm(), lanes: {} };
  for (const l of L) {
    const k = key(l), s = seen.get(k);
    if (typeof s === "number") next.lanes[k] = { running: was.get(k) ?? true, count: s };
    else if (last.lanes[k]) next.lanes[k] = last.lanes[k];
  }
  fs.writeFileSync(CHECK_FILE, JSON.stringify(next) + "\n");
  fs.writeFileSync(MEM_FILE, JSON.stringify(memSeen) + "\n");
  const folded = woke(fold, news, epoch(), win);
  writeFold(FOLD_FILE, fold);
  tell(toldQs);
  const r = replaced as { id: string; host: string; at: string } | null;
  // What it found comes first, and why it woke and the heartbeat last, so the end of its output
  // (all a finished background command shows) is enough. Every way of waking exits 0 (a
  // background command's failure status would read as something gone wrong).
  if (ended) say(ended);
  if (r) {
    const line = `woke: replaced by another overseer: ${r.id} on ${r.host}, since ${r.at}`;
    say("This thread no longer oversees the factory: stop here, and don't wait again. The lanes go on; the new overseer has them.");
    say(line);
    note(as, `wait: ${line}`);
    return 0;
  }
  let why: string;
  if (stopped.length) why = `woke: a lane stopped: ${stopped.join(" ")}${news.length ? " (and news, above)" : ""}`;
  else if (news.length) {
    const kinds = new Map<string, number>();
    for (const l of news) { const k = l.split("\t")[3] ?? ""; kinds.set(k, (kinds.get(k) ?? 0) + 1); }
    why = `woke: news: ${[...kinds].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0).map(([k, c]) => `${k}${c > 1 ? ` ×${c}` : ""}`).join(", ")}`;
  } else if (check) why = last.at ? `woke: time: nothing to act on since the last check (${last.at})` : "woke: time: a first check, counting from now";
  else if (quiet && end > t0 + quiet) why = `woke: time: ${dur(epoch() - t0)} passed with nothing to act on (past ${mins} min: your timer checked in meanwhile)`;
  else why = `woke: time: ${mins} min passed with nothing to act on${atStake ? ` (30, not ${QUIET_MINUTES}: ${atStake})` : ""}`;
  note(as, `${check ? "check: no wait was running; " : "wait: "}${why}`);
  if (stopped.length) {
    const sm = [...new Set(stopped.map((s) => s.split("/")[0]))].sort();
    process.stdout.write(lines(state(f, sm, true)).map((l) => l + "\n").join(""));
    say(`stopped: ${stopped.join(" ")}`);
  }
  for (const l of L) if (gone.get(key(l))) say(`unreachable at the last look: ${l.m} lane ${l.n}`);
  if (news.length) {
    say("--- for the owner:");
    for (const l of news) { const f = l.split("\t"); say([...f.slice(0, 2), ...f.slice(3, 5)].join(" · ")); }
  }
  if (folded.length) { say(`--- not woken for, as repeats within ${win / 60} min of news of the same kind from the same machine:`); for (const l of folded) say(l); }
  if (later) say(`(${later} more for the morning summary: \`just fleet summary\`)`);
  say(why);
  beat(f);
  // A check that found no wait: the lanes were unwatched, and are again once this returns.
  if (check) say(`no wait is running for ${who}: act on the above, then start one in the background: ${again}`);
  return 0;
}
