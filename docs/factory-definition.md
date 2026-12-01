# A factory as a typed program

A design spike: what it would take to check a factory's setup as a whole,
before the lanes run on it. Nothing here is built. It ends in a
recommendation and one proposed issue, the first checker (a shape check,
#60). Below, a bare number in brackets is a lesson in
[docs/lessons.md](lessons.md), and one with a `#` is an issue of this repo.

The idea is the owner's. A harness is the program around a coding agent,
and what it adds to the agent is procedure and checks: its type checker is
made of the CI layer (tests, lint, anything else a command can run), and
done is what the check says. wfactory gives that to a project's work. It
doesn't give it to the factory itself. The tracker's settings, the machines
file, the spec, the recipes and the hooks are a program the lanes run all
night, and nothing checks that program as a whole before it runs. This doc
asks what such a check would be, and what it would have caught.

That is as far as the comparison goes here. Nothing below depends on
mapping the rest of a language onto a harness.

## Where a factory's shape lives today

| Where | What it holds | What checks it |
|---|---|---|
| The tracker's settings | resources, the store's paths, CI steps, the hooks' commands | `just lint`: keys and names |
| Each group | its data values, its machine, the units it waits for, its CI steps | `just lint`: names |
| Each unit | what it uses, the capabilities it needs, its machine, whose data it works on, what it needs | `just lint`: names; an unknown resource or need is refused as the unit is filed |
| The machines file | lanes, capabilities, heavy slots, the memory kept back; accounts and devices in prose | the fleet refuses placeholders |
| The spec | the unit's kinds, the oracle, the gates, the ramp, what must never be lost, all in prose | nothing |
| Recipes and hooks | which locks a command takes, what it writes, what it leaves running | nothing |
| The owner's decisions | where a group is meant to run, what a gate is for | nothing |

The tracker's lint checks that names resolve, and it's good at it: a unit
that uses a resource nobody defined or needs a unit that doesn't exist is
refused as it's filed (lesson 23 is the incident), and one that names a
data group with no data is broken data at the next lint. But it reads the
tracker alone, the first three rows. Four
of the five incidents below sit between two rows: a recipe and the
settings, a unit and a folder, a gate and the groups behind it, a decision
and a group.

## The definition, as types

One value holds what the seven places hold between them. A name is a
string the checker looks up in the record its comment names, so a misspelt
one is an error. Capabilities and unit IDs it takes as written.

```ts
type Name = string;                   // a key of the record the comment names
type Size = string;                   // "12G", as the machines file writes it

interface Factory {
  name: string;
  machines: Record<Name, Machine>;
  resources: Record<Name, Resource>;  // locks: what only so many may hold at once
  places: Record<Name, Place>;        // everywhere a session, a step or a hook reads or writes
  services: Record<Name, Service>;    // processes that outlive the command that started them
  tools: Record<Name, Tool>;          // the recipes and scripts sessions and steps run
  kinds: Record<Name, UnitKind>;
  groups: Record<Name, Group>;
  ci: Record<Name, CiStep>;
  landing: Check;                     // the project's check (just check), as the loop runs it to land a branch
  gates: Record<Name, Gate>;
  ramp: Ramp;
  tidy: Name[];                       // services the last lane on a machine stops
}

interface Machine {
  lanes: number | { day: number; night: number };
  takes: "any" | "pinned";
  can: Name[];                        // capabilities only some machines have
  memory: Size;                       // installed; the heavy jobs' budget is this less reserve and gpu
  reserve: Size;
  gpu?: Size;
  heavy: number;                      // heavy jobs at once
  cache?: Size;
  accounts?: Record<string, string>;  // the account each app runs under here
  sharedWith?: string[];              // who else uses it: the owner by day, another factory's lanes
}

interface Resource {
  title: string;
  slots: number;                      // 1 is one at a time
  per: "machine" | "account" | "factory";
  account?: string;                   // for per "account": which app's
  lock?: { file: string } | { probe: string };
  tracked: boolean;                   // whether the tracker knows it, so a unit can say --uses
}

interface Place {
  // git: every clone, through origin. group: one folder per group on each machine.
  // machine: one per machine, shared by its lanes. clone: a lane's own.
  // outside: not a file here (a published item, an account's login, a device).
  where: "git" | "group" | "machine" | "clone" | "outside";
  path: string;
  // written: thought, so it belongs in git. oracle: what the checks judge by.
  // derived: rebuilt by a tool. input: fetched or supplied. published: what leaves.
  holds: "written" | "oracle" | "derived" | "input" | "published";
  rebuiltBy?: Name;                   // a tool
  leased?: boolean;                   // a group's folder that moves between machines by lease
}

interface Service {
  title: string;
  holds: Name[];                      // resources, for as long as it runs
  memory?: Size;                      // kept whether or not anyone is using it
  stoppedBy: "tidy" | "idle watcher" | "nothing";
}

// What something does beyond the code it commits.
interface Effects {
  takes?: Name[];                     // resources held while it runs
  reads?: Name[];                     // places
  writes?: Name[];                    // places it may write; anything else a session touched is news
  leaves?: Name[];                    // services it starts and leaves running
  memory?: Size;                      // its share as a heavy job
}

interface Tool extends Effects {
  cmd: string;
  namedBy?: string[];                 // words that mean a unit runs it, as a resource's named_by
}

// A kind's effects are its own plus those of the tools it runs.
interface UnitKind extends Effects {
  title: string;                      // what one unit of it is
  match: string[];                    // how to tell a unit is of this kind: a template slug, a tag, an ID glob
  check: "computed" | "independent" | "recorded";
  runs: Name[];                       // tools
  data: "own" | "named" | "every" | "none";       // whose group's data it works on
  declares: { uses?: Name[]; caps?: Name[] };     // what a unit of it tells the tracker today
}

interface Group {
  title: string;
  kinds: Name[];
  data?: Record<string, string>;
  machine?: Name;                     // where the owner placed it, when they did
  ci?: Name[];
  needs?: Name[];                     // units the whole group waits for
}

interface CiStep extends Effects {
  runs: Name[];
  declares: { uses?: Name[]; caps?: Name[]; mem?: Size };
  timeoutMinutes: number;
  ships?: boolean;
  onFail: "unit" | "owner";
}

interface Check extends Effects { cmd: string; timeoutMinutes: number }

interface Gate {
  title: string;
  holds: Name[];                      // groups and kinds held until the owner passes it
  // What passing it sets off, with the count the owner should expect,
  // so a checker can put its own count beside it.
  onPass: { what: "units ready" | "ci due" | "first publish" | "lanes take new data" | "other"; about: string; count?: number }[];
  ends?: string;                      // the ramp step it reviews
}

interface Ramp {
  axes: string[];                     // the ways the cases differ
  cases: Record<Name, { title: string; differs: Record<string, string>; groups: Name[] }>;
  steps: { name: string; cases: Name[]; why: string; gate?: Name; state: "done" | "now" | "later" }[];
}
```

Three parts are new. The rest restates what a factory already records.

- **Places and effects.** Design questions 11 and 14 ask where each kind of
  output lives and who writes it, and the answer goes into the spec as
  prose. Here it's data: every place is named once, and a tool, a unit kind
  or a CI step says which places it reads and writes.
- **Tools.** A unit's effects are mostly its recipes' effects. The script
  takes the lock, so the lock belongs to the tool, and a kind inherits it
  from the tools it runs.
- **The ramp.** Design question 12 writes the steps into the spec. As data,
  each step's size and each case's spread over the axes can be counted.

## Two factories, written by hand

Two of the factories in [docs/lessons.md](lessons.md) were written out
against these types: the mod factory (48 groups, 3,547 units,
three machines, a store, one resource in the tracker) and the recompiler
factory (21 groups, 706 units, two machines, no store, no resource in the
tracker). The files name projects, so they stay out of git, in
`private/factory-definitions/` beside `private/LESSONS.md`, with the two
checkers tried on them.

| | The mod factory | The recompiler factory |
|---|---|---|
| The definition | 214 lines | 144 lines |
| Reading the factory first | 2 to 3 minutes | 2 to 3 minutes |
| Writing it | about 2 minutes | about 2 minutes |
| Read to write it | the spec, the machines file, the settings, a template, 48 group files, five hook files, two tool docs | the spec, both machines files, the settings, 21 group files, a setup hook, the build lock's script |
| Units its kinds account for | 54% of all; 28 of the 38 open | 76% of all; 38 of the 48 open |

The times are an agent's, by the clock between its commands, with the types
already drafted (about three minutes more, once). Writing is cheap. What
costs is in the last row and in the list below.

**What didn't fit the types:**

1. **A unit has no kind.** The tracker records `kind` only for a gate. A
   kind had to be matched to units by ID globs, tags and groups, and that
   missed nearly half of one factory's units and a quarter of the other's,
   because nothing has ever made a unit say what kind of work it is. A
   definition by kinds can't reach those units.
2. **A capability belongs to some units of a kind.** One factory's rebuild
   check needs a faster machine only for some cases. Declared per kind,
   the checker said six groups were placed where two kinds of their units
   could never run. In the tracker one open unit needs such a capability,
   and it sits on a machine that has it.
3. **Slots that differ by machine.** Heavy slots do, and one machine was
   allowed a second copy of a tool the others run one of. `slots` is one
   number.
4. **A resource nobody can lock.** The owner's own device, used "only after
   asking each time", and a game account the owner also plays on. Both are
   one-at-a-time, and what holds them is a question or a habit.
5. **Two factories on one machine.** They share its memory, its heavy slots
   and its CPU, and each one's budget doesn't know about the other's. A
   definition is one factory's; `sharedWith` is a sentence.
6. **Adding to the oracle against changing it.** Most kinds may add a test
   and none may change one. `writes: ["oracle"]` can't say which; only the
   diff can.
7. **What must never flow somewhere.** "Never read the held-out case while
   designing a rule", "nothing derived from the original in the public
   repo", "sessions never copy data". Effects list what may be written.
   They have no word for a place something must not come from.
8. **A second repo.** One factory keeps derived code in a private repo
   linked into every clone, which sessions commit and push to outside the
   loop's landing. `where` has no value for it, and the checker called it
   "written by hand and not in git".
9. **Time.** A lease's life, a claim's liveness, when CI comes due. A
   definition has no clock.
10. **The modes.** A sweep's or a sprint's workers write the same folders
    as lanes do, and hold leases differently. The definition assumes lanes.
11. **History.** A gate that was dropped, groups whose work was deleted.
    The definition says what the factory is now, and the tracker still
    holds what it was: dead groups had to stay in the definition, or read
    as drift.
12. **Grain.** The project's check is one tool here, but one part of it
    reads a group's folders and another is the same for every group. To
    see a CI step that runs once per group for the same result (#34), each
    part would have to be a tool.

One thing changed the types: the ramp's cases. In the mod factory a case is
a group. In the recompiler factory a case is a game, whose work is spread
over several groups, and the held-out case shares a group with the cases it
is held out from. So a case is its own record that names its groups.

A checker over the two definitions (about 200 lines, run in a tenth of a
second) printed 48 lines for the mod factory and 22 for the recompiler
factory. Four of each only restate a gate's effects as declared, which
leaves 44 findings and 18. Of the 44: five are traces of the incidents
below; 18 are traces
of a lesson or an open issue, 12 of them one fact said once per job per
machine; six are hazards the factory already handles with a rule kept by
hand; and 15 are noise, from the grain and the history above. Of the 18:
six are real and unhandled, seven are true and either deliberate or handled
by such a rule, and five are noise.

## What a checker would have caught

Three marks. **Caught**: a check finds it from what's recorded today, or
from the definition as written here; the last column says which, and
whether it was run in this spike. **Needs X**: the definition as written
here lacks X too, and it's checkable once X is recorded. **Not
checkable**: no definition holds it.

The last column names the next section's layers: the first checker reads
only what a factory already has, a check at landing compares what a unit
declared with what its session touched, and the whole definition is the
types above.

### The five recent incidents

| Incident | Mark | From what |
|---|---|---|
| **A shared tool that is in fact a lock, and isn't declared a resource.** One factory's test runner plays its tests in the game. It holds the editor's lock file and a turn lock of its own, and units that run it are filed without the editor, by the spec's own rule. One night a build waited over two hours behind queued test calls. | Caught | **The first checker, from its trace; run.** A search of the recipes, the scripts and the project's own source for lock files printed four that no resource names (the runner's turn lock among them, and one false alarm) and 15 files that take the lock of the one resource the tracker has. It can't say which units run them. The whole definition can: there the same lock is "taken through the test runner by eight kinds and steps, and the tracker has no such resource". |
| **Units declared to use no data that write a group's data** (#33). | Caught | **At landing; not run.** A unit's `data` is already the declaration. Where a project has a check before landing (`ci.land`) and a store, the loop already looks in every group's folders for files written since the unit's round began; what's missing is saying so when the group isn't the unit's. To see it before a session runs needs a kind on the unit: of the 801 units of one factory's shared-code kind, 742 hold no group's data. |
| **A lease that expired while its holder was still writing.** Work done by hand held a group's lease with nothing renewing it; a lane took the stale lease and copied the store's older copy over the fresh one. | Not checkable | It is a fact about the clock. A definition can say who should hold a lease, never that the holder is alive. What catches it is a check as the copy is made (the copy down that refuses to replace local work the store never saw, #44). |
| **A gate whose side effects nobody listed.** Passing a gate that held 31 groups left CI ready to run in 24 of them, none worked on in two weeks, so every lane's queue would have opened with it; 15 minutes later an agent turned those 24 off one at a time. | Caught | **The first checker; not run on the incident.** What passing a gate frees, and whose CI can come due, follows from the tracker's `needs`. By the time of this spike the 24 groups' CI was off, so the checker had nothing to print; the tracker's log has the pass and the 24 edits. With the definition, the count the owner expects sits beside the computed one. |
| **A group meant for one machine, not pinned.** | Caught | **The first checker, from its trace; run.** A group's machine is a field already. It was unset, while a decision and the machines file said in sentences where the group runs. The checker sees the trace: all 17 of the group's open units were pinned one by one. Before any unit is pinned only the sentences hold the intent, and no checker reads those. |

### Lessons

| Lesson | Mark | From what |
|---|---|---|
| Never weaken the check to go green (4) | Caught | **At landing; not run.** The oracle's paths are a place in the definition, and git says what a branch changed: an existing test or baseline changed with no decision naming the change. One factory built this by hand inside its own check. The types can't tell a new test from a changed one; the diff can. |
| The lost laptop-day (8) | Not checkable | Both losses were one-off steps a person ran by hand, outside any unit. `just rebuildable` already covers the standing half. |
| Lanes on one machine share `work/` (9), and "main is red" with main fine (45) | Caught | **The whole definition; run.** What the project's check reads. For the mod factory the checker printed: it reads three places that sessions on the same machine write mid-unit, so its verdict is the machine's. For the recompiler factory, whose outputs are per clone, it printed one shared folder of fetched data. |
| Shared code written twice (11) | Not checkable | Whether two units are the same work is meaning. `add-unit`'s warning about similar units is the heuristic. |
| Heavy jobs take turns (12) | Caught | **The whole definition; run.** Each tool's memory. The lesson's own fault, heavy jobs running at once, the slots now prevent. The checker printed the other side of the same rule: nine kinds in one factory run a job of 8G or more through their tools and don't declare heavy, so a lane takes one with every slot held and sits queued. |
| Whatever a lane starts, a lane stops (13) | Caught | **The whole definition; run.** Services, and what stops each. It found a warm game that the factory's tidy leaves running by design, and another program nothing stops. It missed a third, which the machines file records as holding 12G until someone stops it by hand: no tool in the definition starts it, and the checker knows only what the definition says. |
| Publishing is CI, not a unit (15) | Not checkable | The incident was scheduling: publish units kept losing to other work. What a definition can flag is a kind that ships. The rule tried (a place outside the factory changed with no capability and no gate in front of it) flagged a measurement on the owner's device in one factory, and missed a first publish from inside a unit in the other, because that kind carries a capability for something else. |
| A resource's title where its name belonged (23) | Caught | **Today.** The tracker refuses the write. The first checker is the same kind of check, over more than the tracker. |
| From one case to all of them (26) | Caught | **The whole definition; run.** The ramp as data: "this step adds 30 cases after a step of 1, with no review before it". It also asked of three later cases in the recompiler factory whether each was the one least like those done; they were alike on purpose. It can't judge whether the axes are the right ones. |
| Landings behind an idle editor's reservation (42, 45, #38) | Caught | **The whole definition; run.** Each machine's memory (today in prose only), each job's, and what a service keeps while idle: "on this machine the build can't start while the editor holds its 18G, idle or not". The memory budget enforces this at run time; this says it before the night. |
| Checks claimed before they could pass (32) | Not checkable | Whether a reference exists yet is state. The `checks.ready` hook is the run-time answer. |
| Shared fixes filed as a unit per case (33) | Needs X | A kind on units. Then a kind that writes only derived places is a re-run, which is the build's job. |
| One folder was the cache, the workspace and the release (35) | Caught | **The whole definition; run.** Places and tools: "this folder is rebuilt by one tool, and six others write it too". Design question 14 asks it in prose. |
| A step that is the same for every group (44, #34) | Needs X | The check's parts as separate tools, each saying what it reads. The hand definitions were too coarse to see it. |
| Check the real target (1), a goal set before anything existed (30), the reference was the oracle (34) | Not checkable | A field can say what the oracle runs against. Whether a stand-in is equivalent, or the goal is the one the owner wants, is a fact about the world. |

The table has 18 of the 47 lessons. The rest are left out because a
definition of a factory's shape has little to say about them: they are
about the runtime's own code (a lane's merge that skipped the claim's
checks, one question waking the overseer once per lane, the tracker's
commits on main), about the opening and the owner's calls, or about how a
run is reported.

Of the five incidents, four are caught: three by the first checker from
what factories already have, and one at landing from a declaration that
already exists. Two of the first checker's three it catches from a trace
(a lock file in a script, units pinned one by one), so a person still has
to judge the finding; the gate's count is exact. No definition catches the
fifth.
Of the fifteen rows of lessons, eight are caught, six of them only by the
whole definition; two need something the definition as written lacks; and
five were never about shape.

## Three layers

### 1. The first checker: what factories already have

It reads the tracker's state, the machines file and the recipes, and
declares nothing new.

- **Machines.** Every machine an open unit or a group is pinned to runs
  lanes. Every capability an open unit or a CI step needs is listed by some
  machine with lanes, and by the machine it's pinned to.
- **Placement.** A group whose open units are pinned one by one while the
  group isn't; a group with data whose open units are pinned to two
  machines; a group pinned to one machine and leased by another.
- **Locks.** A lock file taken in a recipe, a script or the project's own
  source that nothing in the tracker's resources mentions, and for one a
  resource does mention, how many files take it.
- **Gates.** For each open gate: the open units passing it frees, and the
  groups whose CI can come due, with how many of those have had nothing
  open or done in 14 days. An open gate nothing needs: whatever it's meant
  to hold back is held by a sentence. `just pass` prints the same as it
  records a pass.

Tried by hand (about 110 lines, read-only) on the two factories as they
stood, it took 0.3 seconds on the larger tracker. On the mod factory these
four rules printed six findings: the unpinned group; the test runner's two
locks; two more locks nobody had named; and one false alarm (the lanes'
own lock folder, which a real checker knows). On the recompiler factory
they printed two: the build lock, and an open gate nothing needs. They
printed nothing about the gate incident, as the table says.

A fifth rule was tried and left out: units that hold no group's data and
name a group's folders, or a rebuild of a named group, in their own text.
In the mod factory it counted 173 of the 1,478 units that hold no group's
data, and a search of a unit's title and detail can't say which of them
wrote anything.

- **To build:** one unit of work. The checks are joins over data the
  tracker already loads, plus a table read and a search of the recipes.
- **To use:** nothing to write. It runs in `just lint` as warnings and
  before the lanes start. A warning, never broken data: lanes refuse to
  start only over broken data (lesson 10), and several of these findings
  are judgement calls. Lint inside a landing's check, and `lint --broken`,
  skip it, so a landing pays nothing for it.
- **What it can't do:** say which units run a tool, or what a session
  wrote.

### 2. Declared effects, checked at landing

Each unit kind says what it may write, and landing compares that with what
the session touched. Two pieces of it need no kind, because the
declaration exists already:

- **Data.** A unit's `data` says whose folders it may write. Where a
  project has a check before landing (`ci.land`) and a store, the loop
  already looks in every group's folders for files written since the
  unit's round began, to pick which groups to check. Reporting the ones
  that aren't the unit's is the open issue on units that write without a
  lease (#33), and there it costs a landing nothing the scan doesn't
  already. A factory with a store and no such check would pay for the scan
  anew: a walk of each group's folders, which the tracker gives up on past
  200,000 files, so measure it before turning it on there. On a machine
  with two lanes the scan can't tell whose files they are when two such
  units run at once; it says "one of".
- **The oracle.** A list of paths in the settings. A landing whose diff
  changes an existing test or baseline, with no decision naming the
  change, goes back. Exact, because git says what a branch changed, and
  seconds. Lesson 4 puts a hook like this off until "an agent has actually
  been caught gaming it", and the landing review already looks for a
  weakened test. This spike read no such incident, so that stands.

The rest needs a kind on every unit: which places it may write in git,
which tools it runs. The diff is exact for git. Folders shared by a
machine's lanes are judged by file times. Nothing at landing sees an
effect outside the factory.

- **To build:** the data report is a unit of work, and so is the oracle's
  paths when their time comes. Kinds are more: a field on units, kinds in
  the settings, a place for each path, and a rule for what happens to a
  branch that wrote outside its kind.
- **To use:** every unit filed needs a kind, and sessions file units all
  night. Units made from a template get theirs free (the template's slug).
  The others get it from whoever files them, which is one more thing for a
  session to get wrong, and the hand definitions' kinds missed a quarter to
  a half of the units that exist.

### 3. The whole definition

The types above as a file per factory, with a checker over it: tools and
their locks, services and what stops them, each job's memory against each
machine's, the ramp.

- **To build:** the checker tried here is about 200 lines; a real one, with
  the rule that compares the definition with the tracker, is several times
  that.
- **To use:** an agent that has read the factory writes its definition in
  minutes. Keeping it true is the cost. It is a second copy of facts that
  live in seven places, and the two copies disagree unless something
  checks them against each other or makes one from the other. One of the
  two factories shows how that goes without any definition: its spec says
  a group's units get their machine from the group, and the group carries
  none. That group's work was dropped since, so nobody met it.
- **What it found that nothing else did:** the memory a service keeps
  while idle, what tidy doesn't stop, kinds that run heavy jobs without
  saying so, places written by more than the tool that rebuilds them, a
  project's check whose verdict is the machine's, a ramp step's size. A
  third of what it printed was noise.

## Recommendation

1. **Build the first checker now.** It is filed as a proposed issue (#60).
   It catches three of the five incidents, two of them from a trace, it
   costs a factory nothing to use, and it runs in under a second.
2. **Report data written without a lease at landing,** as the fix for the
   open issue (#33). It is the one piece of declared effects whose
   declaration and whose scan both exist. Leave the oracle's paths where
   lesson 4 put them.
3. **Don't build the whole definition as a file.** Three of the things it
   found need one fact each, and each fact can be one more field where it
   already lives, read by the first checker:
   - a machine's memory, as a column of the machines file's table: with
     each job's share, which the budget already measures, that gives the
     jobs that can't start beside an idle service;
   - a resource's lock file: with its `named_by`, which already holds the
     words that mean a unit runs the tool that takes it, that gives the
     units that take a lock without saying so;
   - what a factory leaves running, as lines its tidy answers for.

   That keeps one copy of each fact. The other things it found (a folder
   written by more than the tool that rebuilds it, a project's check that
   reads what the machine holds, the size of a ramp step) are what design
   questions 14, 11 and 12 ask in prose as a factory is set up. They are
   the reason to come back to a definition, once units have kinds and the
   project's check has parts: until then a file per factory is a second
   copy of every fact, and a third of what its checker says is noise.
4. **Don't add a kind to units yet.** It is what layers 2 and 3 both wait
   on, and it costs something at every unit filed. Decide it after the
   data report has run for a while: if units keep writing where their kind
   wouldn't, kinds are worth their cost, starting with the units a
   template makes.
5. **Keep the ramp in the spec, and let the first checker read its
   gates.** A gate nothing needs, and what passing a gate frees, are the
   parts of the ramp a command can check today. Whether the next case is
   the one least like those done stays the owner's call at the review.

| Layer | To build | To use, per factory | Of the five incidents |
|---|---|---|---|
| The first checker | one unit of work | nothing | three caught, two of them from a trace |
| Data written without a lease, at landing | one unit of work | nothing | one more caught |
| A kind on every unit | a field, kinds in the settings, a rule at landing | a kind on each unit filed | the same one, before the session runs |
| The whole definition | a checker several times the 200 lines tried, and a rule against drift | 150 to 220 lines, kept true by hand | none the others miss |

The lease that expired under its holder is in no row: it is caught as the
copy is made (#44).
