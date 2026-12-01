// hold and give: a group's data held by hand for a sweep or a sprint (docs/sweep.md,
// docs/sprint.md), the way a lane holds it. hold takes the group's lease, held by hand so that it
// never goes stale (nobody's lanes beat it meanwhile), copies the store's copy down if nothing
// here is at stake (take's own copy down, refused over work the store never saw), and marks the
// copy as owing the store a copy back: whatever the run writes there is on its way to the store,
// so a lane's take here copies it back first (tend), and no copy down, cache eviction or release
// treats it as the store's. give copies it back and gives the lease back.
import { busyHere } from "./store-aside.ts";
import { send } from "./store-copy.ts";
import { here } from "./store-here.ts";
import { due, gf, glock, listing, localStamp, marks, ownTorn, ready, remoteOf, retryOf, stamped, unchanged } from "./store-local.ts";
import { code, gitShort } from "./store-remote.ts";
import { take } from "./store-take.ts";
import { fields, isFile, log, out, rm, who } from "./store-util.ts";
import { data, heldHere, tr, uname } from "./store-tracker.ts";

// The group's lease, if it's this machine's and held by hand: by which session, since when.
// (The tracker's state as last synced: hold and give confirm the lease itself with origin.)
export function holdOf(g: string): { at: string; by: string } | null {
  try {
    const l = (JSON.parse(tr(["leases", "--json"], "ignore").stdout) as { id: string; host: string; hold?: { at: string; by: string } }[]).find((x) => x.id === g);
    return l?.host === here.host && l.hold ? l.hold : null;
  } catch { return null; }
}
// What the store's stamp says wrote a copy held by hand: the session that held it.
const byHand = (by: string) => `by hand (${by || "a session"})`;

// hold <group>. 0: held, the copy here the store's or newer; 1: not held, nothing changed (it says
// why); 3: held, but the copy down was refused over work the store never saw (the lease stays held,
// so no other machine starts from the store's older copy meanwhile); 2: failed (a lease taken now
// is given back).
export function hold(g: string): number {
  if (!g) { console.error("store: hold <group>"); return 2; }
  if (!data([g])) return 2;
  const no = (why: string) => { console.error(`store: hold: ${g} not held: ${why}`); return 1; };
  const was = holdOf(g);
  // Held already, with a copy down under it finished and no refusal standing: marked again (a
  // lane's look may have copied it back since), nothing copied. Short of that, the take below
  // tries again (or is refused again).
  if (was && ready(g) && !isFile(gf(g, "refused")) && heldHere(g)) {
    glock(g);
    due(g, byHand(was.by), gitShort());
    console.log(`${g}: held by hand on ${here.host} already (by ${was.by}, since ${was.at})`);
    return 0;
  }
  const busy = busyHere(g);
  if (busy) return no(busy);
  // Leased here already (the lanes' lease, or a hold this machine's tracker hadn't seen): its copy
  // down may be done. Taken now: copied down unless the copy here is the store's.
  const mine = heldHere(g);
  const r = tr(["lease", "take", g, "--hold"], "pipe");
  if (code(r) !== 0 || !heldHere(g)) return no(`${out(r.stderr ?? "").replace(/^tracker: /, "") || "origin can't confirm the lease"} (\`just tracker leases\`)`);
  const rc = take(mine ? [g] : [g, "--new"]);
  if (rc === 3) {
    console.error(`store: hold: ${g}'s lease is held here, but its copy here holds work the store never saw, so nothing was copied down. Say which copy counts (\`just store take ${g} --new --keep\` keeps that work; \`--replace\` lets the store's copy replace it, kept aside), then \`just store hold ${g}\` again. Until then nobody works on ${g}, here or on another machine.`);
    return 3;
  }
  if (rc !== 0) {
    if (!mine) tr(["lease", "release", g, "--held", "--why", "store hold couldn't copy its data down"], "ignore");
    console.error(`store: hold: ${g} not held: ${rc === 1 ? "no room in this machine's cache for its data" : "copying its data down failed"}${mine ? `; its lease stays ${here.host}'s, held by hand (\`just tracker lease release ${g} --held\` lets it go)` : "; its lease is given back"}`);
    return rc === 1 ? 1 : 2;
  }
  // The group's lock is take's, held until this command ends.
  const h = holdOf(g);
  due(g, byHand(h?.by ?? ""), gitShort());
  log(`${g}: held by hand (by ${h?.by ?? "this session"}); its lease doesn't go stale, and what's written to its copy here goes to the store with \`just store give ${g}\``);
  console.log(`${g}: held by hand on ${here.host}: work on its data here, then \`just store give ${g}\``);
  return 0;
}

// give <group>: the copy here goes back to the store, stamped as the hold's, and the lease goes.
// Only by the lease holder, only over the copy it came from (as up), with no session or CI run on
// it and no unit's outputs waiting to land in it. 0: given back; 1: refused, nothing changed and
// the hold stands (it says why and what to do); 2: failed (run it again).
export function give(g: string): number {
  if (!g) { console.error("store: give <group>"); return 2; }
  const d = data([g]);
  if (!d) return 2;
  glock(g);
  const no = (why: string) => { console.error(`store: give: ${g} not given back: ${why}`); return 1; };
  if (!heldHere(g)) return no(`${here.host} doesn't hold its lease, or origin can't say so (\`just tracker leases\`); only the lease holder's copy goes to the store`);
  const h = holdOf(g);
  if (!h) return no(`its lease here isn't held by hand: it's the lanes', and they copy it back and release it themselves (\`just store hold ${g}\` first, if a run by hand took it)`);
  const busy = busyHere(g);
  if (busy) return no(busy);
  const waiting = marks(g, "unmerged").map((f) => fields(f)?.[0] ?? "").map((u) => u ? uname(u) : "a unit");
  if (waiting.length) return no(`the copy here holds the outputs of ${waiting.join(", ")}, waiting to land; the hold stands until ${waiting.length > 1 ? "they have" : "it has"} landed (a lane's look copies them back), then give it again`);
  const rs = remoteOf(g);
  if (rs === null) { console.error(`store: give: can't read the store; ${g} is still held`); return 2; }
  if (rs && rs !== localStamp(g) && !ownTorn(g, rs)) return no(`the store's copy has moved on since the copy here was its (${who(rs)}), and a copy back only goes over the copy it came from; the hold stands. \`just store take ${g} --new --keep\` brings the store's copy down under the work here and puts that work back on top; then \`just store give ${g}\``);
  // Nothing written since the copy was the store's (each file as stamped, and no other copy back
  // owed than the hold's): the store's copy and stamp stay as they are, so no other machine's
  // copy stops being current for nothing.
  const asWas = rs !== "" && rs === localStamp(g) && unchanged(g, d) && stamped(g).size === listing(d).length && !(isFile(gf(g, "unsent")) && retryOf(g).unit !== byHand(h.by));
  if (asWas) { rm(gf(g, "unsent"), gf(g, "retry")); log(`${g}: nothing written since the copy here was the store's; nothing copied back`); }
  else if (send(g, byHand(h.by), gitShort()) !== 0) { console.error(`store: give: copying ${g} back failed; it's still held, and \`just store give ${g}\` tries again`); return 2; }
  const r = tr(["lease", "release", g, "--held", "--why", "given back by hand"], "pipe");
  if (code(r) !== 0) { console.error(`store: give: ${g} is on the store, but its lease couldn't be given back (${out(r.stderr ?? "") || "origin unreachable"}): \`just store give ${g}\` again, or \`just tracker lease release ${g} --held\``); return 2; }
  rm(gf(g, "ready"));
  console.log(`${g}: on the store and given back`);
  return 0;
}
