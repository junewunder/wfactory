// store.sh --help: what the store keeps where, and its commands.
export const HELP = `
store.sh — copy a group's data between this machine and the store, for loop.sh.

A group with data (its \`data\` values in tracker/groups/<g>.json) keeps its big
files on the store (tracker/project.json "store": remote, paths, inputs), not
in git. One machine at a time leases a group (the tracker, on main); the loop
copies its data down after taking the lease and back after each unit whose
work is on main, and after each run of the group's CI that rebuilt any of it
(its steps run main's code, so what they write is main's: a run elsewhere
would otherwise rebuild it again). Only
the lease holder ever writes a group's folder on the store. Sessions never
copy data. Everything goes by rsync (over ssh for a host:path remote), never a
network mount. Any copy that fails fails loudly: nothing is stamped or
released on a copy that didn't finish, and a copy back is tried again at each
look (after 2, 4, 8, 16, then every 30 minutes) until it goes through. An empty
copy here is never copied back or stamped.

The store keeps only merged work. With branches (an origin), a unit's outputs
are copied back once its branch is on main. A unit whose branch waits to land
(main broken, a merge unit) has its outputs held here, and copied back when it
lands. An unfinished unit (handed back, interrupted, a question, a lane killed
mid-session) gets the store's copy put back over the copy here, and what that
replaces is kept in aside/ until the unit has landed or is dropped, and the unit's
card says where. When the same unit is claimed again on this machine, its set
goes back into the copy here before its session (restore), if the set holds
that unit's outputs alone, they were built from the commit its branch is on
now (or from one where nothing that feeds the group's build differs: the
project's ci.affected hook, asked with FACTORY_CI_AFFECTED_ONLY=<group>, says
"<group>\\tunchanged"; a commit this clone hasn't got is fetched from origin
first), the copy here is still the one they were made over, and nothing else in
it is waiting to reach the store (another lane's session or CI run, another
unit's outputs waiting to land, a copy back owed);
otherwise its next session rebuilds them from its branch, and is told so. Nothing is copied back or put back while
another session here is working on the group: the copy has its outputs too.

On the store:
  <remote>/groups/<g>/<name>/    each data path (project.json store.paths, by name)
  <remote>/stamps/<g>.json       the unit, commit and host that last wrote it ("ci": <g> instead
                                 of a unit when the group's CI run did; {"copying": …} while a
                                 copy back is under way)
  <remote>/inputs/<input>/…      read-only inputs (downloads, extracted archives); laptops copy down the parts a unit reads
On this machine (work/.store/, shared by the lanes):
  groups/<g>.json         the stamp of the copy here; equal to the store's = current
  groups/<g>.list         the files of the copy here when it was stamped (name, size, time), and
                          those a CI run here wrote since (clean --since)
  groups/<g>.mirror       that listing came from a copy that mirrored the store (each file in it
                          was on the store); only then does a copy down trust it file by file
  groups/<g>.cistart.<lane>  a CI run in that lane started on a copy as stamped ("clean") or not;
                          only a clean start's writes go into the listing
  groups/<g>.dirty.<lane> a session in that lane is working on it: its unit, and its loop's
                          pid and start time. One whose loop is gone (a lane killed) ended unmerged
  groups/<g>.unmerged.<u> the copy here has outputs of unit <u> (/ as +) that aren't on main yet
  groups/<g>.unsent       a copy back is due: one started and didn't finish, failed, or waits
  groups/<g>.retry        for a due copy back: its unit ("ci" for a CI run's), commit, failed tries
                          and the last one's time. A CI run's alone, once the store has moved on
                          since, is dropped, not set aside: what it wrote is main's
  groups/<g>.used         touched on every copy, for least-recently-used eviction
  groups/<g>.ready        a take under this machine's current lease finished: the copy here
                          is the store's or newer (gone when the lease is released)
  groups/<g>.refused      a copy down here was refused over work the store never saw (below):
                          what it found. While it's there every copy down is refused, and
                          the event is told once for as long as nothing about it changes
  inputs/…                a marker per input part already copied down
  ran                     a session ran here since the last leave (the loop touches it as
                          each one ends): the next leave ends a run of the lanes, for the
                          kept sets below
  aside/<g>-<time>/       what a copy down replaced or deleted in a copy not proven to be
                          on the store, by path name, less what the store has byte for
                          byte and (unless worked on here) what's still as the copy here
                          was last stamped (the store's older copy, or a CI run's:
                          groups/<g>.list) and what store.rebuilt matches. A set that
                          stays ("check", below) keeps the store.rebuilt files too: with
                          them it's the whole of what was replaced, and can be put back.
                          Its .kind says "older" when the copy here wasn't worked on and
                          the copy down only replaced files with newer ones from the
                          store: deleted at once (event store-aside-old). "unmerged": what
                          putting the store's copy back replaced, the outputs of the units in
                          .units (.from: each one's session and branch commit, as its lane knew
                          them when it ended; .base: the stamp of the copy they were made over);
                          put back by restore. "units": the same with finished units' outputs
                          that hadn't reached the store, which can't be told apart: never put
                          back. Else "check": nothing recorded whose work all of it is (event
                          store-aside). \`aside put-back\` puts one back by hand.
                          No unit is filed for a set and no session sorts one. The rule
                          (\`aside sort\`): an "unmerged" or "units" set is deleted once every
                          unit it names is dropped, or done with its branch landed on main by
                          the tracker's record of the landing (event store-aside-removed);
                          done by hand, still merging or reopened doesn't count, nor does a
                          set without its .units or .from. Every other set stays, and each run
                          of the lanes here it outlasts whole ends with one line for the
                          morning summary (event store-aside-kept; .night marks a set the
                          last run ended with): what it holds, how old it is, why it stays

Why a copy differs from the store's: it was there before the store (older outputs, an
older pipeline's layout), or something wrote the group's folders without its lease (a
unit whose data is none or another group, a folder two groups share, a command run by
hand outside the lanes). tracker/project.json store.rebuilt lists files a pipeline step
rebuilds, as globs over <name>/<path> (\`*\` crosses folders, e.g. "out/*",
"proj/Cache/*.bin"): their differences don't matter, so they aren't kept
(\`tracker rebuilt add <glob> --why "…"\` adds one).

A copy down happens when this machine takes a new lease, and not when the copy
here is current. A lease it already holds means the copy here is the newest
only once a take under that lease has finished (groups/<g>.ready): another
lane's copy down still running is waited for, and one that failed is done
again. If the copy here isn't proven to be on the store (no stamp, a
session worked on it, a copy back that didn't finish, files changed since its
stamp), whatever the copy down replaces or deletes goes to aside/ first.

Work the store never saw is never replaced. Before a copy down replaces a copy
here, it looks, in the data paths the store holds for the group, for files that
store.rebuilt doesn't match, that aren't as the copy was last stamped (changed
or added since; with no stamp, or one that didn't mirror the store, every
file), and that are newer than the store's copy (its stamp's time; a stamp with
no time, from a copy back cut short, counts every such file). If there are any
(work done by hand with no store command, say), the take is refused (exit 3)
with nothing copied and the copy here left as it is. The lane gives its unit
back and keeps the group's lease on this machine, and no unit or CI of the
group starts here while the refusal stands. No other machine starts from the
store's older copy while that lease is alive: like any lease, it goes stale
half an hour after this machine's lanes stop. An event (store-unseen) says how
many files and how new the newest is, once for as long as that's the same. Nothing is copied back for it either: a newer file
doesn't show the copy here was made from the store's. Once refused, the copy
stays refused, even after another machine's copy back has made the store's
copy the newer one, until someone says which copy counts, on that machine,
with one of:
  factory/store.sh take <group> --new --keep      the work here counts: the store's copy comes
                                   down, the work goes straight back on top of it (each file as
                                   it was; files only the store has stay), and it reaches the
                                   store with the next copy back. Takes the group's lease if
                                   nobody holds it
  factory/store.sh take <group> --new --replace   the store's copy counts: it comes down, and
                                   the work it replaces or deletes is kept as a "check" set
                                   (\`aside put-back\` can still put it back; \`aside drop\` removes it)
Either covers whatever the copy here holds, refused or not (work with old
times too). Either way a file here still as the copy was last stamped isn't
that work: it's the store's own older copy, so the store's newer one takes its
place.
The check goes by file times alone, and reads only the copy here (a stat per
file: about 50 ms for 15,000 files). A file touched but not changed, or written
by a clock that runs ahead, is refused too, and waits for someone to say. Work
with old times (copied in with its times kept) isn't refused: the copy down
treats it as it always has, set aside, or deleted as an older copy where
nothing marks the copy as worked on and each file it replaced is older than
the store's.

The cache. Groups' data here stays under this machine's Cache in
docs/machines.md (inputs and aside/ aren't counted). Before a new lease's copy
down would go over it, the least recently used groups are deleted that this
machine doesn't lease and that are safe: nothing marks them worked on or
unsent, and either their stamp matches the store's and \`rsync --dry-run\` has
nothing to send, or the store has moved on from them (another machine
leased the group since) and their files are exactly as listed when they last
matched the store. Failing that, the lane skips units that need a new lease.

Usage:
  factory/store.sh take <group> --unit <id> [--new] [--mark <unit> <pid>]  a claimed unit's data (--mark:
                                   then mark it as worked on by that session, as \`dirty\`): with --new (the claim
                                   took a new lease) make room and copy down unless current; then
                                   the unit's inputs. Exit 1: no room; 3: refused over work the
                                   store never saw (above); other non-zero: failed.
  factory/store.sh take <group> --new (--keep | --replace)  by hand, after such a refusal: copy down
                                   anyway, and put the work here back on top of the store's copy
                                   (--keep) or keep it aside (--replace); see above
  factory/store.sh end <group> <unit> [<commit> [<built>]]  the unit's session ended (its outputs built
                                   from commit <built>, read before landing): copy back if its work is on
                                   main (or there are no branches), hold its outputs if its branch waits
                                   to land, put the store's copy back if it's unfinished. Exit 2: a copy
                                   back failed (it's tried again at each look)
  factory/store.sh restore <group> <unit>     the same unit claimed again, on its branch: put its own set
                                   back (see above). Prints a line for its session. Exit 0: put
                                   back; 1: no set of its; 3: its set refused (other units' outputs
                                   in it, built from a commit whose build differs or can't be
                                   compared, the copy moved on, or other
                                   work here not on the store yet)
  factory/store.sh up <group> <unit> [<commit>]  copy back now (lease holder only) and stamp it
  factory/store.sh dirty <group> [<unit> <pid>]  a session in this lane (its loop's pid) is about to work on it
                                                 (unit "ci": a CI run, which writes it too: a live one
                                                 holds up a put-back and a copy back)
  factory/store.sh clean <group> [--since <epoch> [--up <commit>]]  this lane's CI run on it is over;
                                                 --since: when it started, so the files it wrote go into
                                                 the copy's stamp listing (CI runs main: they're rebuilt
                                                 from git); --up: then copy them back, as the group's CI
                                                 at <commit>, if the run started on the store's copy and
                                                 nothing else here is waiting to reach the store (else
                                                 nothing, or they go with the copy back owed). As \`up\`:
                                                 the lease holder only, only over the copy it came from;
                                                 a failure is owed, tried again at each look. Exit 2: failed
  factory/store.sh release-idle                  settle what each copy here owes the store (above), then
                                                 release leases with nothing left here, once safe
  factory/store.sh leave [--now]                 the last lane stopping: copy back and release
                                                 (--now, "stop now": release only what's already safe)
  factory/store.sh safe <group>                  exit 0 if the copy here may be deleted
  factory/store.sh adopt <group>                 (migrations) stamp the copy here current, only if rsync
                                                 shows it identical to the store's; exit 1 if it isn't
  factory/store.sh seed <group> --from <path>    a group whose data starts outside groups/ (a shared pool,
                                                 an import): on the store, move <path>/<name> (path names,
                                                 <path> relative to the store) into groups/<group>/ and
                                                 stamp it, in one go; then copy it down if this machine
                                                 holds the lease (else the next claim's copy down brings
                                                 it). Refuses (exit 1) if another machine leases the group,
                                                 the group has files on the store or a stamp other than an
                                                 empty copy's (bytes 0), or it's leased here and the copy
                                                 here has files. Run again after a failure, it carries on:
                                                 stamps a move cut short, or copies down a seeded group
  factory/store.sh status                        groups here: size, current, worked on, leased (held by hand)
  factory/store.sh aside                         list what's set aside here, and what the rule says of each
  factory/store.sh aside sort                    apply the rule: delete older-only sets and each set whose
                                                 units have all landed or are dropped, and leave the rest;
                                                 release-idle and leave run it, and so does each lane as
                                                 it starts
  factory/store.sh aside audit <set>             each file in a set the store doesn't hold byte for byte:
                                                 store-newer (an older copy), aside-newer or not-on-store
  factory/store.sh aside drop <set>              delete a set by hand (one the rule leaves)
  factory/store.sh aside put-back <set>          put a set nothing accounts for (kind "check") back over
                                                 the group's copy here, each file as it was (files only the
                                                 copy has stay), and remove the set; the copy then owes the
                                                 store a copy back, sent at the next look. It takes the
                                                 group's lease if nobody holds it. Only over a copy that is
                                                 the store's current one, where each file the set goes over
                                                 is on the store too, with no session or CI run on it, no
                                                 unit's outputs waiting to land and no copy back owed.
                                                 Exit 1: refused, nothing changed (it says why); 2: failed
                                                 (run again once what stopped it is fixed)
  factory/store.sh hold <group>                  by hand, before a sweep's or a sprint's workers write the
                                                 group's data (docs/sweep.md, docs/sprint.md): take its lease,
                                                 held by hand so it never goes stale, copy the store's copy
                                                 down as a lane's take does (only where nothing here is at
                                                 stake: refused over work the store never saw), and mark the
                                                 copy as owing the store a copy back, so a lane's take here
                                                 copies it back first and nothing replaces it. Exit 1: not
                                                 held (another machine's lease, a session on it), nothing
                                                 changed; 3: held, but the copy down was refused (say which
                                                 copy counts with take --keep or --replace, then hold again)
  factory/store.sh give <group>                  the end of a hold: copy the group back, stamped "by hand
                                                 (<session>)", and give its lease back. As up: the lease holder
                                                 only, only over the copy it came from. Exit 1: refused, the
                                                 hold stands (a session on it, a unit's outputs waiting to
                                                 land, or the store moved on: take --new --keep, then give
                                                 again); 2: failed (run it again)
  factory/store.sh init                          once, for a new store: make its stamps/ folder. A store
                                                 without one (a dataset not mounted, a wrong path) is
                                                 an outage, never "nothing there yet"

Environment: FACTORY_HOST (else the hostname), FACTORY_STORE (the remote,
overriding project.json), FACTORY_CACHE (the limit, overriding the machines
file; e.g. 100G, or none), FACTORY_STORE_RETRY (minutes before a failed copy
back's second try, doubling up to 30; default 2).
`;
