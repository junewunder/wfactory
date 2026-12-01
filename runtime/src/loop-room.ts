// A lane past its machine's count in docs/machines.md (a start's --lanes N asked for more than
// the table's: a sweep or a sprint run wide, say) is one the owner never sized the machine for.
// So the count a start asks for is no limit of its own, and the machine's memory is: such a lane
// claims a merge or a unit only while there's room for one more session (heavy.ts, roomFor), and
// waits between units while there isn't, as a lane waits for work. The lanes within the table's
// count start as they always did.
// Room for a session: $FACTORY_SESSION_ROOM (a size), default 4G, what a heavy job reserves when
// nothing is known of it. A session's own heavy work takes its turns in the budget as it comes
// (`just capped`), so this covers the session itself and what it runs outside those.
// A machine with no row in the file, or a Lanes cell that's no count, says nothing of its lanes:
// none waits.
import { bytes, roomFor } from "./heavy.ts";
import { laneCount, laneMax, machineGet, showLanes } from "./machines.ts";
import type { Loop } from "./loop.ts";

const GiB = 1024 ** 3;

// "" when the lane may claim (it's within its machine's count, or there's room); else why not,
// for its log and the overseer.
export function sessionRoom(l: Loop): string {
  const c = laneCount(machineGet(l.host, "lanes") ?? ""), n = Number(l.lane);
  if (!c || !(n > laneMax(c))) return "";
  const why = roomFor(bytes(process.env.FACTORY_SESSION_ROOM) ?? 4 * GiB);
  return why && `no room for another session on ${l.host}: ${why}. Lane ${n} is past the machine's count (docs/machines.md gives ${l.host} ${showLanes(c)}), so it takes a unit only while the memory has room; \`just heavy\` there shows what holds it`;
}
