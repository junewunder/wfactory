// A lane past its machine's count in docs/machines.md (a start's --lanes N asked for more than
// the table's: a sweep or a sprint run wide, say) is one the owner never sized the machine for.
// So the count a start asks for is no limit of its own, and the machine's memory is: such a lane
// claims a merge or a unit only while there's room for one more session (heavy.ts, roomFor), and
// waits between units while there isn't, as a lane waits for work. The lanes within the table's
// count start as they always did.
// Room for a session: $FACTORY_SESSION_ROOM (a size), default 4G, what a heavy job reserves when
// nothing is known of it. A session's own heavy work takes its turns in the budget as it comes
// (`just capped`), so this covers the session itself and what it runs outside those. Each
// running lane's newest claim counts as that much in use for a minute (claimedRoom), so lanes
// started together aren't all told the same room while their sessions are still small.
// It's a look, not a reservation, and it only holds back a claim: with no room the tracker is
// still asked what there is to take (loop-claim.ts), so a lane with nothing left stops as any
// lane does.
// A machine with no row in the file, or a Lanes cell that's no count, says nothing of its lanes:
// none waits.
import { bytes, roomFor, roomTaken } from "./heavy.ts";
import { laneCount, laneMax, machineGet, showLanes } from "./machines.ts";
import type { Loop } from "./loop.ts";

const GiB = 1024 ** 3;

const room = () => bytes(process.env.FACTORY_SESSION_ROOM) ?? 4 * GiB;
// The machine's count, when this lane is past it.
const past = (l: Loop) => { const c = laneCount(machineGet(l.host, "lanes") ?? ""); return c && Number(l.lane) > laneMax(c) ? c : null; };

// A lane has claimed a merge or a unit: its session's room counts as in use from now, for the
// lanes past the count that look next. (Any lane's: one within the count starts a session too.)
export function claimedRoom() { roomTaken(room()); }

// "" when the lane may claim (it's within its machine's count, or there's room); else why not,
// for its log and the overseer.
export function sessionRoom(l: Loop): string {
  const c = past(l), n = Number(l.lane);
  if (!c) return "";
  const why = roomFor(room());
  return why && `no room for another session on ${l.host}: ${why}. Lane ${n} is past the machine's count (docs/machines.md gives ${l.host} ${showLanes(c)}), so it takes a unit only while the memory has room; \`just heavy\` there shows what holds it`;
}
