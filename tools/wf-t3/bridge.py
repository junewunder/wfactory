"""wf-overseer: an MCP server that makes a T3 (or any MCP) chat thread the overseer of a wf factory's run.
The thread follows the guide (overseer.md) and wakes itself by running the wait command in the background.

  python3 bridge.py ROOT FACTORY           serve MCP on stdio for the factory binary FACTORY run in ROOT
  python3 bridge.py wait ROOT FACTORY [--minutes N] [--attended-by NAME]
                                           block until any machine of ROOT reports news in the wake tier
                                           or a new fault, or N minutes pass. A machine
                                           that does not answer at all is a fault at once, one whose
                                           status took too long only when the next look is slow too. The default doubles from 20 minutes up to 110 after
                                           each time wake, even with summary items. It can print up to 6 minutes
                                           after N, so whatever runs it must allow longer. Print what happened
                                           by machine, including which faults cleared and how its last
                                           hours compare with the day before (spent trend), then
                                           "woke: news" or "woke: time". The last line is always the
                                           guide's path and when to read it again. Always exit 0.
                                           Stopped by a signal, print only the machines it could
                                           not reach and the guide's line, or nothing if it reached all.
                                           With NAME, wait as that overseer: attend each run that opens
                                           meanwhile and nobody attends, and once another is the overseer
                                           print the superseded line and move no cursor
  python3 bridge.py waiting ROOT FACTORY --attended-by NAME
                                           say whether a wait of the overseer NAME is running now. Print one of
                                           "waiting:", "superseded:" (another is the overseer now)
                                           or "not waiting:", the last followed by what NAME's last wait
                                           printed, since the cursors have moved past it. Exit 0 for all three
  python3 bridge.py wakes ROOT FACTORY [--since TIME]
                                           print the record of every wait of ROOT, one JSON object a line, oldest
                                           first; --since leaves out the waits that ended before an ISO time
                                           (local unless it names an offset)
  python3 bridge.py report ROOT FACTORY    print the facts of the daily report and change nothing: "All is well." or
                                           what is not, what could not be read, when the last wait on record ended, and each machine's run.
                                           overseer_start and overseer_take_over return a ready schedule_task call
                                           whose thread runs this once a day
  python3 bridge.py replay FACTORY STATE-COPY --from TIME --to TIME
                                           print the wakes one factory's news would have given an overseer
                                           between two past ISO times, had each wait begun as the one before
                                           ended: a line on what is left out, then one line per wake in the
                                           format of wakes.jsonl. STATE-COPY is a copy of the factory's state
                                           directory, since reading it with a newer FACTORY can change it.
                                           Each wait is read as of its limit, so a question or a break that
                                           ended before then is told only if another item woke that wait first. The
                                           trend is left out
  python3 bridge.py outside-check ROOT FACTORY
                                           print how to be told when the machine that watches the runs of ROOT
                                           goes quiet itself, with the script to put on a timer. It changes nothing
  python3 bridge.py install [DIR]          copy bridge.py, test_bridge.py and docs/overseer.md into DIR
                                           (default ~/.local/share/wf-t3), backing up the old bridge.py
  python3 bridge.py remote HOST DIR PROG [ARGS...]
                                           run PROG ARGS in DIR on HOST over ssh with every argument
                                           quoted, so it can be a factory command in config.json

State lives in BASE = DIR/wf-oversee-<hash of ROOT>: cursors.json holds each machine's news cursor,
which overseer_start and overseer_take_over set to the present and each wait moves on. faults.json holds the
keys of the standing faults each machine's waits have told, which those two tools forget. Who the overseer is
lives in the factories, not here: those two tools attend every machine's open run under a new name. The local run says who
is current while it is open and attended. Without one, an overseer is replaced once any machine's open run names another.
waiting-NAME.lock is locked by every wait of the overseer NAME for as long as its process lives.
wakes.jsonl is only ever appended to: each wait adds one line, under the lock that guards the cursors, with
  began, ended    UTC times
  minutes, overseer
                  the wait limit and the name it waited as, null when none was given
                  (older lines have a generation number instead)
  ended_by        news, fault, time, superseded, failed (error says why) or stopped (by a signal)
  machines        by name: host, cursor_before, cursor_after, state (news, news_error, unreachable, superseded when
                  another overseer attends there, stopped before it answered, or not_asked), items as the factory gave them, new_faults and cleared_faults,
                  and error or faults_error where one could not be read
  text            what the wait printed; items a superseded wait got are in machines but were never shown

Optional DIR/config.json:
  {"path": [dirs prepended to PATH],
   "roots": {"ROOT": {"factories": {"NAME": {"command": [...]}}}}}
Each factory listed for a root is another machine of its runs: its command is an argv prefix to which
factory arguments are appended, often bridge.py remote HOST DIR PROG.
"""
import datetime as dt, queue, threading
import argparse, fcntl, hashlib, itertools, json, math, os, pathlib, re, secrets, shlex, shutil, signal, socket, subprocess, sys, time, urllib.parse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from mmap import ACCESS_READ, mmap

Path = pathlib.Path
HERE = Path(__file__).resolve().parent
NOTES = Path('docs')/'overseeing-a-run.md'
ROOT = FACTORY = NAME = BASE = None
OVERSEER = None
FAULTS_EVERY = 5*60
STATUS_LIMIT = 40
SLOW_LOOKS_TO_WAKE = 2
TREND_LIMIT = 20
KILL_GRACE = 2
MINUTE = 60
NEWS_GRACE = 2*60
WAIT_MINUTES = (20, 40, 80, 110)
DAILY_REPORT_AT = '09:00'
BACKSTOP_EVERY = 60*60


OUTSIDE_CHECK = '''All that watches a run is on one machine, so when that machine sleeps or loses its network, only something off it can tell the operator.
That is a dead man's switch: a service that expects a ping at intervals and alerts when none comes.
Setting it up is the operator's choice: an agent signs up for no service and sends no pings unless they ask.

1. Make a check at a service such as Healthchecks.io, or host one on another machine that is always on.
   Let it expect a ping every 10 minutes and alert after 90 without: any shorter, and a failed turn that the hourly backstop mends raises an alert.
2. Send its alert somewhere the operator sees away from the desk.
3. Put its ping URL in a file only the operator can read, such as `~/.config/wf/outside-check-url`, since whoever has it can keep the check quiet.
4. Save this script.
   It pings while the attending overseer waits or no run is open here, and needs `jq` and `curl`.

   ```sh
   #!/bin/sh
   export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
   cd ROOT || exit 1
   status=$(FACTORY status --json) || exit 1
   if [ "$(printf '%s' "$status" | jq -r '.run == null')" != true ]; then
     name=$(printf '%s' "$status" | jq -r '.attended.by // empty')
     [ -n "$name" ] || exit 1
     python3 BRIDGE waiting ROOT FACTORY --attended-by "$name" | grep -q '^waiting:' || exit 1
   fi
   curl -fsS -m 20 -o /dev/null "$(cat ~/.config/wf/outside-check-url)"
   ```
5. Run it every 10 minutes from a timer, such as the crontab line `*/10 * * * * /bin/sh PATH-TO-SCRIPT`.
6. Try it once: stop the timer until the alert arrives, then start it again.
7. Say in the project's `docs/overseeing-a-run.md` that the check exists and on which machine its timer runs.
   The timer moves with the overseer when another machine takes over.

When the alert comes, the operator wakes the machine or asks a thread on another one to take over.
If the stack lander went down with it, run `merge-here --from` with that machine's name too.
'''


def outside_check(root, factory):
    named = {'ROOT': Path(root).resolve(), 'FACTORY': Path(factory).absolute(), 'BRIDGE': Path(__file__).resolve()}
    print(re.sub(r'\b(ROOT|FACTORY|BRIDGE)\b', lambda found: shlex.quote(str(named[found[0]])), OUTSIDE_CHECK), end='')


def superseded_line(by):
    return (f'superseded: another thread{f", {by}," if by else ""} has taken over as the overseer. Stop waiting, run nothing more '
            'for this run, delete the backstop task this thread scheduled, and tell the operator in one line that this thread has handed over.')


def config():
    path = HERE/'config.json'
    return json.loads(path.read_text()) if path.exists() else {}


def session_env(env):
    """systemctl --user needs the user bus; some MCP hosts start servers without it."""
    uid = os.getuid()
    if not env.get('XDG_RUNTIME_DIR'):
        env['XDG_RUNTIME_DIR'] = f'/run/user/{uid}'
    bus = Path(env['XDG_RUNTIME_DIR'])/'bus'
    if not env.get('DBUS_SESSION_BUS_ADDRESS') and bus.exists():
        env['DBUS_SESSION_BUS_ADDRESS'] = f'unix:path={bus}'
    return env


def setup(root, factory):
    global ROOT, FACTORY, NAME, BASE
    ROOT = Path(root).resolve()
    FACTORY = str(Path(factory).resolve())
    NAME = 'wf-oversee-' + hashlib.sha256(str(ROOT).encode()).hexdigest()[:16]
    BASE = HERE/NAME
    os.umask(0o077)
    os.chdir(ROOT)
    os.environ.pop('WF_STATE_DIR', None)
    extra = [str(Path.home()/'.cargo/bin'), str(Path.home()/'.local/bin')] + config().get('path', [])
    os.environ['PATH'] = os.pathsep.join(extra + [os.environ.get('PATH', '/usr/bin:/bin')])
    session_env(os.environ)
    BASE.mkdir(exist_ok=True)


def run(*args, timeout=45, check=True, full_error=False):
    p = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout)
    if check and p.returncode:
        error = ConnectionError if p.returncode == 255 else RuntimeError
        if full_error:
            raise error('\n'.join(s.rstrip('\n') for s in (p.stdout, p.stderr) if s) or 'command failed')
        raise error((p.stderr or p.stdout or 'command failed')[-1200:])
    return p.stdout.strip()


class StatusTooSlow(RuntimeError):
    pass


def status_of(command):
    try:
        return json.loads(run(*command, 'status', '--json', timeout=STATUS_LIMIT))
    except subprocess.TimeoutExpired:
        raise StatusTooSlow(f'status took too long: no answer within {STATUS_LIMIT} seconds') from None


def status():
    return status_of([FACTORY])


def active(s):
    r = s.get('run') or {}
    return bool(r.get('id') and not r.get('ended_at') and (not r.get('until') or dt.datetime.fromisoformat(r['until']) > dt.datetime.now(dt.timezone.utc)))


def going(s):
    """Whether this status or view shows a run that has not ended. It may be past its end time and draining, unlike an active one."""
    r = s.get('run') or {}
    return bool(r.get('id') and not r.get('ended_at'))


def read(path, default=None):
    return json.loads(path.read_text()) if path.exists() else ({} if default is None else default)


def write(path, value):
    tmp = path.with_name(f'{path.name}.{os.getpid()}.tmp')
    tmp.write_text(json.dumps(value))
    tmp.replace(path)


@contextmanager
def exclusive():
    with (BASE/'control.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def machines():
    """Every machine of the root's runs, by name: this one, then the ones config.json lists."""
    configured = (config().get('roots', {}).get(str(ROOT)) or {}).get('factories', {})
    return {'local': [FACTORY]} | {name: f['command'] for name, f in configured.items() if name != 'local'}


def command_of(machine):
    every = machines()
    if machine not in every:
        raise ValueError(f'Unknown machine {machine!r}. Choose one of {", ".join(every)}.')
    return every[machine]


def host(name, command):
    if name == 'local':
        return socket.gethostname()
    return command[command.index('remote')+1] if 'remote' in command[:3] and len(command) > command.index('remote')+1 else name


def unreachable_reason(name, error):
    if name == 'local' and isinstance(error, FileNotFoundError) and not Path(FACTORY).exists():
        return f'The local factory binary has moved from {FACTORY}. Register the bridge again with the new path.'
    return str(error).strip()[-400:]


def answer_of(*args):
    """The exit code, output and errors of a command that has TREND_LIMIT seconds to answer. One that hangs is killed with all
    it started. One that cannot be killed is left behind and told of: nothing here waits for it without a limit."""
    p = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True)
    try:
        out, err = p.communicate(timeout=TREND_LIMIT)
        return p.returncode, out, err
    except subprocess.TimeoutExpired:
        late = f'no answer within {TREND_LIMIT} seconds'
        try:
            kill(p, signal.SIGKILL)
            p.wait(timeout=KILL_GRACE)
        except PermissionError as e:
            late += f', and it could not be stopped: {e.strerror}'
        except subprocess.TimeoutExpired:
            late += ', and it has not ended since it was killed'
        raise TimeoutError(late) from None
    finally:
        p.stdout.close()
        p.stderr.close()


def machine_view(name, command, local=None):
    def owner_digest():
        code, out, err = answer_of(*command, 'goals', 'digest')
        if code or not out.strip():
            reason = brief(last_error(err) or out) or f'it printed nothing (exit {code})'
            return dict(owner_digest=None, owner_digest_error=reason)
        return dict(owner_digest=out.rstrip())

    try:
        with ThreadPoolExecutor(1) as beside:
            digest = beside.submit(owner_digest)
            s = local if name == 'local' and local is not None else status_of(command)
    except StatusTooSlow as e:
        return dict(machine=host(name, command), error=str(e), slow=True)
    except OSError as e:
        return dict(machine=host(name, command), error=unreachable_reason(name, e), unreachable=True)
    except Exception as e:
        return {'machine': host(name, command), 'error': str(e)[-400:]}
    try:
        summary = digest.result()
    except Exception as e:
        summary = dict(owner_digest=None, owner_digest_error=brief(e))
    fields = ('lane', 'unit', 'step', 'since', 'running', 'left_down')
    lanes = [{k: l.get(k) for k in fields} for l in s.get('lanes') or []]
    goal_lanes = [{k: l.get(k) for k in ('name', 'label', 'state', 'goal', 'first_reading', 'latest_reading', 'started_by') + fields} for l in s.get('goal_lanes') or []]
    return dict(machine=host(name, command), run=s.get('run'), active=active(s), attended=s.get('attended'), counts=s.get('counts'), lanes=lanes, goal_lanes=goal_lanes,
                needs_the_owner=s.get('needs_the_owner'), waits=s.get('waits'),
                broken_branch=s.get('broken_branch'), github=s.get('github'), faults=s.get('faults'),
                not_read=s.get('not_read') or [], faults_not_judged=s.get('faults_not_judged') or [],
                faults_not_over=s.get('faults_not_over') or [], **summary)


def status_or_error(name, command):
    try:
        return status_of(command)
    except StatusTooSlow as e:
        return dict(error=str(e), slow=True)
    except Exception as e:
        return dict(error=unreachable_reason(name, e))


def statuses(every):
    """Each machine's status by name, or just why it could not be read, under error."""
    with ThreadPoolExecutor(len(every) or 1) as pool:
        found = {name: pool.submit(status_or_error, name, command) for name, command in every.items()}
        return {name: f.result() for name, f in found.items()}


def views(local=None, every=None):
    every = every or machines()
    with ThreadPoolExecutor(len(every)) as pool:
        found = {name: pool.submit(machine_view, name, command, local) for name, command in every.items()}
        return {name: f.result() for name, f in found.items()}


def trend_of(name, command):
    """What spent trend prints on one machine, or why it was not read."""
    try:
        code, out, err = answer_of(*command, 'spent', 'trend')
    except OSError as e:
        return dict(trend_error=unreachable_reason(name, e))
    if code or not out.strip():
        return dict(trend_error=brief(last_error(err) or out) or f'it printed nothing (exit {code})')
    return dict(trend=out.rstrip())


def trends(every):
    with ThreadPoolExecutor(len(every) or 1) as pool:
        found = {name: pool.submit(trend_of, name, command) for name, command in every.items()}
        return {name: f.result() for name, f in found.items()}


def views_with_trends(local=None):
    every = machines()
    with ThreadPoolExecutor(1) as beside:
        trended = beside.submit(trends, every)
        seen = views(local, every)
        return {name: view if view.get('unreachable') else view | trended.result()[name] for name, view in seen.items()}


def legacy_watch(r):
    """The systemd unit the earlier bridge ran a model watch in for this run."""
    return NAME+'-'+str(int(r['id']))+'.service'


def retire_watch(r):
    unit = legacy_watch(r)
    try:
        state = run('systemctl', '--user', 'is-active', unit, timeout=30, check=False)
    except (OSError, subprocess.TimeoutExpired):
        return None
    if state not in ('active', 'activating', 'reloading'):
        return None
    try:
        run('systemctl', '--user', 'stop', unit, timeout=60)
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as e:
        return f'{unit} (stop failed: {str(e).strip()[-300:]})'
    return unit


def attend_all(name, every):
    """Attend the run of each of these machines as name. Returns why by machine for those where that failed."""
    missed = {}
    with ThreadPoolExecutor(len(every) or 1) as pool:
        for machine, f in {m: pool.submit(run, *command, 'attend', name, '--json', timeout=STATUS_LIMIT) for m, command in every.items()}.items():
            try:
                f.result()
            except Exception as e:
                missed[machine] = unreachable_reason(machine, e)
    return missed


def attend(seen):
    """Become the overseer under a new name on every machine with an open run in these statuses, the local one first since it says who is current.
    A machine whose status was not read is tried too. Forget the faults told, so the new overseer is told each one standing.
    Returns the machines attended, and those that could not be, with why."""
    global OVERSEER
    name = 'overseer-' + secrets.token_hex(4)
    every = {machine: command for machine, command in machines().items() if going(seen[machine]) or seen[machine].get('error')}
    attended = []
    if going(seen['local']):
        run(*every.pop('local'), 'attend', name, '--json')
        OVERSEER = name
        attended = ['local']
    missed = attend_all(name, every)
    attended += [machine for machine in every if machine not in missed]
    if not attended:
        raise RuntimeError('No open run could be attended: ' + '; '.join(f'{machine}: {why}' for machine, why in missed.items()))
    OVERSEER = name
    with exclusive():
        write(BASE/'faults.json', {})
    return attended, missed


def own_command(verb, *args):
    return shlex.join([sys.executable, str(Path(__file__).resolve()), verb, str(ROOT), FACTORY, *args])


def wait_command():
    return own_command('wait', '--attended-by', OVERSEER)


def daily_report():
    """The call that schedules the daily report. Its title is the same for every overseer of ROOT, so a later one finds the task."""
    prompt = (f'Write the daily report on the factory run in {ROOT} for its operator, who may be away and '
              f'read it on a phone. Run this command once, in the foreground:\n\n{own_command("report")}\n\n'
              'Your reply is the report, in at most ten short lines. Start with "All is well" or with what is not, what needs the operator first. '
              'Say what the command could not read, and do not call all well then. '
              'Name each unit and question by what it is about, with its number after it in parentheses. Always say when the overseer\'s last wait ended. '
              'If a run is unattended, say that its overseer has stopped, and that asking a new thread to take over as the overseer starts another. '
              'If the command fails, that is what is not well: give its error.\n\n'
              'Change nothing: do not take over, act, answer a question or start anything. Ask nothing with a dialog and leave nothing running '
              'in the background, since either keeps this thread from finishing. End your turn once the report is written.')
    return dict(tool='schedule_task', arguments=dict(title=f'Daily report: {ROOT.name} factory', prompt=prompt, bindToCurrentThread=False,
                                                     schedule=dict(type='fixed_time', timeOfDay=DAILY_REPORT_AT)))


def backstop():
    """The T3 schedule_task call that wakes this thread again after a turn that failed before it started the next wait."""
    prompt = (f'Backstop for {OVERSEER}, the overseer of the factory run in {ROOT}. Run this first:\n\n{own_command("waiting", "--attended-by", OVERSEER)}\n\n'
              'If it prints "waiting:", do nothing: run no other command, report nothing and end the turn.\n'
              'If it prints "superseded:", do what that line says and nothing else.\n'
              'If it prints "not waiting:", an earlier turn ended before it started the next wait. Handle the news it prints as step 4 of the '
              'overseer guide says, checking the factory\'s status first for what was already handled. If the run has ended, go to step 5. '
              f'Otherwise start the next wait in the background so its exit wakes you, as step 3 says:\n\n{wait_command()}')
    return dict(tool='schedule_task', arguments=dict(
        title=f'Overseer backstop: {ROOT.name} ({OVERSEER})', prompt=prompt, schedule=dict(type='interval', everyMs=BACKSTOP_EVERY*1000),
        bindToCurrentThread=True, clientRequestId=f'backstop-{OVERSEER}'))


def attended_by(s):
    return (s.get('attended') or {}).get('by')


def replaced_by(name, seen):
    """Who is the overseer in place of name, by these statuses or views. An open local run that is attended says so alone.
    Without one, any machine whose run names another does, unless that one attended before name did:
    then it is an earlier overseer, on a machine that name could not reach when it took over.
    A local machine that is only slow may have a run that says otherwise, so until it answers nobody is replaced."""
    local = seen.get('local') or {}
    if local.get('slow'):
        return None
    if active(local) and attended_by(local):
        return attended_by(local) if attended_by(local) != name else None
    since = {}
    for attended in (s['attended'] for s in seen.values() if going(s) and attended_by(s)):
        at = instant(attended['attended_at']) if attended.get('attended_at') else None
        known = since.setdefault(attended['by'], at)
        since[attended['by']] = min(known, at) if known and at else None
    own = since.pop(name, None)
    return next((by for by, at in since.items() if not (own and at and at < own)), None)


def superseded_now(name):
    """replaced_by for this moment, asking the other machines only when the local one does not say. A machine that cannot say is passed over."""
    if not name:
        return None
    every = machines()
    seen = statuses({'local': every.pop('local')})
    if not (active(seen['local']) and attended_by(seen['local'])):
        seen |= statuses(every)
    return replaced_by(name, seen)


def guide_path():
    return next((p for p in (HERE/'overseer.md', HERE.parent.parent/'docs'/'overseer.md') if p.exists()), None)


def guide_missing():
    return f'No overseer guide beside the bridge ({HERE/"overseer.md"}): run bridge.py install from the wfactory repo.'


def guide():
    if guide_path():
        return guide_path().read_text()
    raise RuntimeError(guide_missing())


def guide_line():
    """The last line of every wait, since a compacted thread keeps only a summary of the guide it was handed once."""
    if path := guide_path():
        return f'guide: {path} is the overseer\'s guide. If it is not in this conversation word for word, read it again before you act.'
    return f'guide: {guide_missing()}'


def news_now(command):
    return json.loads(run(*command, 'news', '--json', timeout=60))['cursor']


def mark_now():
    """Move every reachable machine's news cursor to the present, so the first wait reports only what comes next."""
    every = machines()
    with ThreadPoolExecutor(len(every)) as pool:
        found = {name: pool.submit(news_now, command) for name, command in every.items()}
    cursors, unreachable = {}, {}
    for name, f in found.items():
        try:
            cursors[name] = f.result()
        except Exception as e:
            unreachable[name] = str(e)[-400:]
    save_cursors(cursors)
    return unreachable


def save_cursors(new):
    with exclusive():
        write(BASE/'cursors.json', read(BASE/'cursors.json') | new)


def utc(at):
    return at.astimezone(dt.timezone.utc).isoformat(timespec='milliseconds').replace('+00:00', 'Z')


def now():
    return utc(dt.datetime.now(dt.timezone.utc))


def end(record, ended_by, text):
    """Settle what ended a wait and print it, with the guide's line last."""
    text = f'{text}\n{guide_line()}'
    record.update(ended=now(), ended_by=ended_by, text='\n'.join(t for t in (record['text'], text) if t))
    print(text, flush=True)


def fail(record, error):
    record['error'] = str(error)
    end(record, 'failed', f'wait failed: {error}\nwoke: time')


def append_wake(record):
    """Add one line to the record. The caller holds the lock."""
    with (BASE/'wakes.jsonl').open('a+b') as f:
        torn = False
        if f.seek(0, os.SEEK_END):
            f.seek(-1, os.SEEK_END)
            torn = f.read(1) != b'\n'
        f.write((b'\n' if torn else b'') + json.dumps(record).encode() + b'\n')


def wait_minutes(recent, overseer=None):
    """Count consecutive time wakes for this overseer, including waits with summaries."""
    quiet = 0
    for wake in reversed(recent):
        if wake.get('overseer') != overseer or wake.get('ended_by') != 'time':
            break
        quiet += 1
        if quiet == len(WAIT_MINUTES) - 1:
            break
    return WAIT_MINUTES[quiet]


def longest_wait(minutes):
    """The seconds within which a wait of this limit has printed, however slow the machines are.
    A machine can take the whole limit of a status six times: in a look begun just before the deadline and in the last look, each followed by
    attending a run that opened, and then when the local machine and after it the others are asked who attends."""
    return minutes*MINUTE + NEWS_GRACE + 6*STATUS_LIMIT


def newest_wakes():
    """Every whole line of the append-only record, read from its end under the lock."""
    with exclusive(), (BASE/'wakes.jsonl').open('rb') as f, mmap(f.fileno(), 0, access=ACCESS_READ) as log:
        end = len(log)
        while end:
            start = log.rfind(b'\n', 0, end - 1) + 1
            line, end = log[start:end], start
            try:
                wake = json.loads(line)
            except ValueError:
                continue
            if isinstance(wake, dict):
                yield wake


def recent_wakes():
    """Only as many as it takes for the limit to be capped."""
    try:
        return list(itertools.islice(newest_wakes(), len(WAIT_MINUTES) - 1))[::-1]
    except (OSError, ValueError):
        return []


def last_wait():
    """The newest wait on record, past those of replaced overseers, which say nothing about the current one."""
    try:
        return next((w for w in newest_wakes() if w.get('ended') and w.get('ended_by') != 'superseded'), None)
    except (OSError, ValueError):
        return None


def wait_lock(overseer):
    return (BASE/f'waiting-{urllib.parse.quote(overseer, safe="")}.lock').open('a')


def hold_wait_lock(overseer):
    """Show that this overseer waits until the returned file closes, which the kernel does however the process ends."""
    lock = wait_lock(overseer)
    fcntl.flock(lock, fcntl.LOCK_SH)
    return lock


def wait_running(overseer):
    with exclusive(), wait_lock(overseer) as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
    return False


def waiting(overseer):
    """Say whether this overseer has a wait running, and what its last one told if not."""
    if by := superseded_now(overseer):
        return superseded_line(by)
    if wait_running(overseer):
        return f'waiting: a wait of {overseer} is running and wakes its thread when it exits.'
    last = next((w for w in reversed(recent_wakes()) if w.get('overseer') == overseer), None)
    if last is None:
        return f'not waiting: no wait of {overseer} is running, and none has ended yet.'
    return (f'not waiting: no wait of {overseer} is running. The last ended at {last.get("ended")} ({last.get("ended_by")}). The next wait '
            f'will not repeat what it printed:\n{last.get("text") or "(nothing)"}')


def keep(record, cursors, told):
    """Move the cursors and the faults told on, and record the wait, under one lock."""
    with exclusive():
        try:
            if superseded_now(record['overseer']):
                cursors, told = {}, {}
            if cursors:
                write(BASE/'cursors.json', read(BASE/'cursors.json') | cursors)
                for name, cursor in cursors.items():
                    record['machines'][name]['cursor_after'] = cursor
            if told:
                write(BASE/'faults.json', read(BASE/'faults.json') | told)
        except Exception as e:
            fail(record, e)
        append_wake(record)


def wakes(since=None):
    path = BASE/'wakes.jsonl'
    if not path.exists():
        print(f'no wait is recorded yet in {path}', file=sys.stderr)
        return
    with exclusive():
        lines = path.read_text().splitlines()
    for number, line in enumerate(lines, 1):
        try:
            ended = instant(json.loads(line)['ended'])
        except (ValueError, KeyError, TypeError, AttributeError):
            print(f'{path}:{number} is not a whole record, left out', file=sys.stderr)
            continue
        if since is None or ended >= since:
            print(line)


def instant(text):
    return dt.datetime.fromisoformat(text.replace('Z', '+00:00')).astimezone()


def moment(text):
    try:
        return instant(text)
    except ValueError:
        raise argparse.ArgumentTypeError(f'{text!r} is not an ISO time such as 2026-12-19T01:58 or 2026-12-19T01:58:30Z')


def fault_news(told, faults):
    """The faults to wake for, and the told keys that have cleared."""
    standing = {f['key'] for f in faults}
    return [f for f in faults if f['key'] not in told], [key for key in told if key not in standing]


def failure_key(name, kind, reason):
    if kind == 'unreachable':
        return f'unreachable:{name}'
    return f'news_error:{name}:' + hashlib.sha256(reason.encode()).hexdigest()[:12]


def machine_fault_news(name, told, outcome, view, slow_looks=0):
    """Only a status that read what shows a factory fault can clear it, and only a news reply can resolve a news error.
    A fault the factory calls not over keeps its key told while it does not stand, so it wakes nobody when it stands again.
    slow_looks counts the looks in a row whose status took too long: a busy machine is slow once, so the first is no fault."""
    kind, value = outcome
    if view.get('unreachable') and kind in (None, 'stopped'):
        kind, value = 'unreachable', view['error']
    faults = list(view.get('faults') or [])
    if kind in ('unreachable', 'news_error'):
        faults.append(dict(key=failure_key(name, kind, value), since=now(), reason=value))
    stays_slow = view.get('slow') and slow_looks >= SLOW_LOOKS_TO_WAKE
    if stays_slow:
        faults.append(dict(key=f'status_slow:{name}', since=now(), reason=f'{view["error"]}, {slow_looks} looks in a row'))

    def observed(key):
        if key == f'unreachable:{name}':
            return kind in ('unreachable', 'news', 'news_error', 'superseded') or view.get('faults') is not None
        if key.startswith(f'news_error:{name}:'):
            return kind in ('news', 'news_error', 'superseded')
        if key == f'status_slow:{name}' and stays_slow:
            return True
        return view.get('faults') is not None and key not in view.get('faults_not_judged', []) and key not in view.get('faults_not_over', [])

    return fault_news([key for key in told if observed(key)], faults)


def handoff(seen, chosen, *, retired):
    """Attend what these statuses show and return all the overseer needs, with the run of the chosen machine first."""
    notes = ROOT/NOTES
    overseen, not_attended = attend(seen)
    unreachable = mark_now()
    local = None if seen['local'].get('error') else seen['local']
    result = dict(guide=guide(), project_notes=notes.read_text() if notes.exists() else None,
                  run=seen[chosen].get('run'), overseen=overseen, no_open_run=[name for name, s in seen.items() if not s.get('error') and not going(s)],
                  machines=views_with_trends(local), wait_command=wait_command(), backstop=backstop(), daily_report=daily_report(),
                  next='Follow the guide as your job: orient from the notes and machines, report once to the operator, '
                       'make the daily_report call, which updates the scheduled task of its title if there is one, as the guide says, '
                       'call the tool in backstop with its arguments, then run wait_command in the background so its exit wakes you, '
                       'and handle what it prints.')
    if retired:
        result['retired_watch'] = retired
    if not_attended:
        result['not_attended'] = not_attended
    if unreachable:
        result['news_unreachable'] = unreachable
    return result


def start(a):
    machine = a.get('machine', 'local')
    command = command_of(machine)
    with exclusive():
        s = status_of(command)
        if s.get('run') and not active(s):
            raise ValueError('The last run is draining. Wait for it to close before starting another; overseer_status shows when.')
        if not active(s):
            only = [x for label in a.get('only', []) for x in ('--only', label)]
            run(*command, 'up', '--lanes', str(a.get('lanes', 1)), '--until', a.get('until', '8h'), *only, timeout=90)
            s = status_of(command)
            if not active(s):
                raise ValueError('No open run after up. Check the factory status.')
        retired = retire_watch(s['run']) if machine == 'local' else None
    seen = statuses({name: other for name, other in machines().items() if name != machine}) | {machine: s}
    return handoff(seen, machine, retired=retired)


def nothing_open(name, command, s):
    where = f'{name} ({host(name, command)})'
    if s.get('error'):
        return f'{where} could not be asked: {brief(s["error"])}'
    return f'{where}: the last run is draining' if s.get('run') else f'{where} has no run'


def take_over():
    every = machines()
    with exclusive():
        seen = statuses(every)
        chosen = next((name for name in every if active(seen[name])), None)
        if not chosen:
            raise ValueError('No run is open on any machine: ' + '; '.join(nothing_open(name, command, seen[name]) for name, command in every.items()) +
                             '. There is nothing to take over, and nothing was started. Use overseer_start only if the operator asks to start the factory.')
        retired = retire_watch(seen['local']['run']) if chosen == 'local' else None
    return handoff(seen, chosen, retired=retired)


def signed(why):
    """The flags that record who acts and why. A server that never attached has no name to give, so its command is recorded as the operator's."""
    return [*(['--by', OVERSEER] if OVERSEER else []), *(['--note', why] if not why.startswith('-') else [f'--note={why}'])]


def ask_down(command, why, *extra):
    """What down says is in flight on one machine, or why it did not go through."""
    try:
        said = json.loads(run(*command, 'down', *signed(why), '--json', *extra, timeout=90))
        return dict(in_flight=said['in_flight'], unread=said.get('in_flight_unread'))
    except Exception as e:
        return dict(error=brief(last_error(str(e))) or 'it gave no reason')


def in_flight(asked):
    if why := asked.get('error') or asked.get('unread'):
        return f'what is still in flight could not be read: {brief(why)}'
    return 'still in flight: ' + '; '.join(map(titled, asked['in_flight'])) if asked['in_flight'] else 'nothing is in flight'


def ending(r):
    ends = instant(r['until']) + dt.timedelta(milliseconds=r.get('grace') or 0)
    return f'ending at {local_time(utc(ends))}' if ends > dt.datetime.now(dt.timezone.utc) else 'ending now'


def stop_line(view, asked):
    """What became of one machine, by the status it gave after down and never by an earlier one.
    Its clock may be ahead of this one, so a down it took counts even when its stop time has not come here."""
    if view.get('error'):
        taken = 'It took the down, but has not been seen to end since' if asked and not asked.get('error') else 'A run there may still be going'
        return f'not reached: {brief(last_error(view["error"]))}. {taken}.'
    if not going(view):
        return 'stopped: no run is open.'
    if not active(view) or (asked and not asked.get('error') and view['run'].get('until')):
        return f'{ending(view["run"])}; {in_flight(asked or dict(error="it was not asked"))}.'
    if asked and asked.get('error'):
        return f'still running: down failed: {asked["error"]}'
    return f'still running: {"it took the down, but its run is open again" if asked else "it was not asked to stop"}.'


def stop(machine=None, why='the operator asked to stop the factory'):
    """End the runs of the machine named, of all, or of the only one that runs. With several running and none named, end none."""
    every = machines()
    if machine not in (None, 'all'):
        command_of(machine)
    with exclusive():
        seen = statuses(every)
        if OVERSEER and (by := replaced_by(OVERSEER, seen)):
            raise ValueError(superseded_line(by))
        running = [name for name in every if active(seen[name])]
        unclear = machine is None and len(running) > 1
        if machine is None:
            chosen = [] if unclear else running
        else:
            chosen = [name for name in every if machine in ('all', name) and (active(seen[name]) or seen[name].get('error'))]
        draining = [name for name in every if going(seen[name]) and not active(seen[name])]
        with ThreadPoolExecutor(len(every)) as pool:
            found = {name: pool.submit(ask_down, every[name], why, *(['--dry-run'] if name in draining else [])) for name in chosen + draining}
            asked = {name: f.result() for name, f in found.items()}
        after = views(every=every)
    lines = [f'{name} ({view["machine"]}): {stop_line(view, asked.get(name))}' for name, view in after.items()]
    if len(every) == 1 and (after['local'].get('error') or asked.get('local', {}).get('error') and active(after['local'])):
        raise RuntimeError(lines[0])
    result = dict(answer=lines, machines=after)
    if not after['local'].get('error'):
        result['run'] = after['local'].get('run')
    if unclear:
        result['next'] = (f'Nothing was stopped, since runs are open on {", ".join(running)} and no machine was named. If the operator said which they mean, '
                          'call overseer_stop again with that machine, or with all. Otherwise ask them which.')
    else:
        result['next'] = 'Tell the operator the line of each machine. Only one that says stopped has stopped.'
    return result


ACTIONS = [['tracker', verb] for verb in ('requeue', 'park', 'unpark', 'prioritize', 'exempt', 'unexempt', 'answer', 'drop', 'note')] + [['repair-note'], ['resize'], ['goal-lane'], ['up'], ['down']]
ACTION_NAMES = ', '.join(' '.join(command) for command in ACTIONS)
WAIT_IN_SHELL = 'Run up --when-quiet in a shell on that machine with --by NAME --note WHY. The wait can outlast the tool timeout.'


def act(args, why, machine='local'):
    if not any(args[:len(command)] == command for command in ACTIONS):
        raise ValueError(f'Choose one of {ACTION_NAMES}.')
    flags = {arg.partition('=')[0] for arg in args}
    if flags & {'--by', '--note', '--why', '--state-dir'}:
        raise ValueError('Leave --by, --note, --why and --state-dir out of args. The bridge supplies the name and uses why and machine.')
    if args[0] == 'up' and '--when-quiet' in flags:
        raise ValueError(WAIT_IN_SHELL)
    command = command_of(machine)
    with exclusive():
        if not OVERSEER:
            raise ValueError('This server is not attached. Use overseer_start or overseer_take_over first.')
        if by := superseded_now(OVERSEER):
            raise ValueError(superseded_line(by))
        s = status_of(command)
        if not going(s):
            raise ValueError(f'No run is open on {machine!r}, so this overseer is not attached there. overseer_start with that machine opens one.')
        if attended_by(s) != OVERSEER:
            raise ValueError(f'This overseer is not attached to {machine!r}. Check who attends its run.')
        separator = args.index('--') if '--' in args else len(args)
        return run(*command, *args[:separator], *signed(why), *args[separator:], timeout=90, full_error=True)


def tool(name, description, fields=None, required=None):
    return dict(name=name, description=description, inputSchema=dict(type='object', properties=fields or {}, required=required or [], additionalProperties=False))


count = {'type': 'integer', 'minimum': 1, 'maximum': 1000}
string = {'type': 'string', 'minLength': 1}
tools = [
    tool('overseer_start', 'Use when the operator asks, in any words, for you to be the overseer and start the factory. Runs the factory\'s up on machine (default local) when no run is open there (one lane for 8h unless given lanes, until, or only labels); attaches to an open run without changing it, and to those of the other machines. Returns the guide, the project notes, what is overseen, which machines have no open run, every machine\'s status, the wait command and two ready schedule_task calls, the backstop and the daily report: follow the guide as your job from then on.',
         dict(lanes=count, until=string, only={'type': 'array', 'items': string, 'minItems': 1}, machine=string)),
    tool('overseer_take_over', 'Use when the operator asks, in any words, for you to take over as the overseer or to oversee a run that is already going. Attaches to every machine\'s open run, the local one or not, and errors without starting anything when none is open. Returns the guide, the project notes, what is overseen, which machines have no open run, every machine\'s status, the wait command and two ready schedule_task calls, the backstop and the daily report: follow the guide as your job from then on.'),
    tool('overseer_status', 'Every machine\'s run, lanes, lanes for one goal, counts, what waits on the operator and how its last hours compare with the day before (trend), for check-ins. Changes nothing.'),
    tool('overseer_stop', 'Only on an explicit operator request to stop the factory: runs the factory\'s down, which drains the run, on the machine named or on all of them, with the reason in why. Without a machine it ends the only run that is open, and with several open it stops none and lists them. answer has one line for each machine: stopped, ending at a time with what is still in flight, still running, or not reached.',
         dict(machine=string | dict(description='A machine\'s name as overseer_status lists it, or all'), why=string)),
    tool('overseer_act', f'Run a factory command as the attached overseer on machine (default local) and return its output. Give args as one string per argument, e.g. ["tracker", "requeue", "32"], and the reason in why. A unit is its id, its key, OWNER/REPO#N or issue:N; a plain number is always a unit id, never an issue. The bridge supplies --by and --note. Choose one of {ACTION_NAMES}. {WAIT_IN_SHELL}',
         dict(args={'type': 'array', 'items': string, 'minItems': 1}, why=string, machine=string), ['args', 'why'])]


def valid(v, s):
    t = s['type']
    if t == 'integer':
        return type(v) == int and s['minimum'] <= v <= s['maximum']
    if t == 'string':
        return type(v) == str and bool(v.strip()) and '\0' not in v
    if t == 'array':
        return type(v) == list and len(v) >= s.get('minItems', 0) and all(valid(i, s['items']) for i in v)
    return False


def call(name, a):
    spec = next((t['inputSchema'] for t in tools if t['name'] == name), None)
    if spec is None:
        raise ValueError(f'No tool named {name}.')
    if not isinstance(a, dict) or not set(spec['required']) <= a.keys() or not all(k in spec['properties'] and valid(v, spec['properties'][k]) for k, v in a.items()):
        raise ValueError('Invalid arguments. Check the tool schema.')
    if name == 'overseer_start':
        return start(a)
    if name == 'overseer_take_over':
        return take_over()
    if name == 'overseer_status':
        s = status()
        return dict(run=s.get('run'), active=active(s), machines=views_with_trends(s))
    if name == 'overseer_stop':
        return stop(**a)
    if name == 'overseer_act':
        return act(**a)


INSTRUCTIONS = ('When the operator asks you, in any words, to be the overseer, to start the factory and oversee it, call overseer_start. '
                'When they ask you to take over as the overseer, or to oversee a run already going, call overseer_take_over; it never starts a run. '
                'Either returns a guide: from then on it is your job in this thread. Follow it: orient, report once, schedule its daily report and backstop, then run its wait_command '
                'in the background so its exit wakes you, handle what it prints, and run it again. overseer_status is for check-ins; '
                'overseer_stop only when the operator explicitly asks to stop the factory: name the machine they mean, or all, and pass on the line it gives for each. Use overseer_act for factory commands on the operator\'s behalf.')


def serve():
    for line in sys.stdin:
        try:
            req = json.loads(line)
        except ValueError:
            continue
        if 'id' not in req:
            continue
        method = req.get('method')
        response = {'jsonrpc': '2.0', 'id': req['id']}
        if method == 'initialize':
            version = req['params'].get('protocolVersion')
            if version not in ('2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25'):
                version = '2025-06-18'
            result = dict(protocolVersion=version, capabilities={'tools': {}}, serverInfo=dict(name='wf-overseer', version='2.0'),
                          instructions=INSTRUCTIONS)
        elif method == 'tools/list':
            result = {'tools': tools}
        elif method == 'ping':
            result = {}
        elif method == 'tools/call':
            try:
                params = req['params']
                value = call(params['name'], params.get('arguments', {}))
                result = dict(content=[dict(type='text', text=json.dumps(value))])
            except Exception as e:
                result = dict(isError=True, content=[dict(type='text', text=str(e))])
        else:
            response['error'] = dict(code=-32601, message='Unknown method')
        if 'error' not in response:
            response['result'] = result
        print(json.dumps(response), flush=True)


def local_time(at):
    try:
        return dt.datetime.fromisoformat(at.replace('Z', '+00:00')).astimezone().strftime('%m-%d %H:%M')
    except (AttributeError, ValueError):
        return at or ''


def titled(unit):
    return f'{unit["title"]} (unit {unit["unit"]})' if unit.get('title') else f'unit {unit["unit"]}'


def describe(item):
    parts = [local_time(item.get('at')), item.get('kind', '?')]
    if item.get('unit') is not None:
        parts.append(titled(item))
    elif item.get('incident') is not None:
        parts.append(f'incident {item["incident"]}')
    elif item.get('lane'):
        parts.append(str(item['lane']))
    parts.append(item.get('says', ''))
    if item.get('question'):
        parts.append('question: ' + item['question'])
    if item.get('waiting'):
        parts.append(f'{item["waiting"]} waiting on it')
    lines = ['  - ' + ' · '.join(p for p in parts if p)]
    for u in item.get('units') or []:
        again = u.get('stuck_again')
        mark = f' stuck again after {again["actor"]} requeued it at {again["at"]}' if again else ''
        lines.append(f'      - {titled(u)}{mark}: {u.get("why", "")}')
    return '\n'.join(lines)


def last_error(err):
    """A factory's own error, without what it logged before it."""
    return err[err.rfind('\nerror: ') + 1:]


def brief(text):
    return next(iter(str(text or '').strip().splitlines()), '')[:300]


def ago(at):
    minutes = int((dt.datetime.now(dt.timezone.utc) - instant(at)).total_seconds() // 60)
    return f'{local_time(at)}, {minutes // 60}h {minutes % 60}m ago'


def owner_waits(view):
    """The waits only the operator can end, without what is listed already: every open question, and each stuck unit."""
    listed = tuple(f'unit {u["unit"]} ' for u in (view.get('needs_the_owner') or {}).get('stuck') or [])
    for wait in (view.get('waits') or {}).get('waiting') or []:
        on = [thing for thing in wait['on'] if not thing.startswith(('q:', *listed))]
        if wait['only_the_owner_moves'] and on:
            yield f'only a person can move {titled(wait)}, waiting since {ago(wait["since"])}: {"; ".join(map(brief, on))}'


def not_well(view):
    """What the operator should hear of one machine, what needs them first."""
    if view.get('error'):
        return [('cannot be reached: ' if view.get('unreachable') else '' if view.get('slow') else 'its status cannot be read: ') + view['error']]
    needs, attended = view.get('needs_the_owner') or {}, view.get('attended') or {}
    found = [f'a question waits on the operator: {q["title"]} ({q["question"]}), asked {ago(q["asked_at"])}' for q in needs.get('questions') or []]
    found += owner_waits(view)
    if view['active'] and not attended:
        found.append('unattended: no overseer has attended this run')
    elif view['active'] and attended.get('unattended_since'):
        found.append(f'unattended since {ago(attended["unattended_since"])}; {attended["by"]} was the last to attend it')
    found += [f'fault {f["key"]} since {ago(f["since"])}: {brief(f["reason"])}' for f in view.get('faults') or []]
    found += [f'the branch is broken at {b["commit"][:12]} since {ago(b["since"])}: {", ".join(b.get("failing") or []) or "no check named"}'
              for b in view.get('broken_branch') or []]
    return found + [f'stuck since {ago(u["since"])}: {titled(u)}: {brief(u.get("why"))}' for u in needs.get('stuck') or []]


def parts_not_read(view):
    """What a status that answered in time left out or shows from earlier, and why."""
    return list(dict.fromkeys(f'{brief(part["why"])}; {part["instead"]}' for part in view.get('not_read') or []))


def run_line(view):
    run = view.get('run')
    if not run:
        return 'no run is open'
    counts = ', '.join(f'{count} {state}' for state, count in (view.get('counts') or {}).items() if count)
    return f'run {run["id"]} is {"open" if view["active"] else "over or draining"}' + (f': {counts}' if counts else '')


def report():
    """Print the facts of the daily report. The last wait is told even when all is well, since a dead overseer reports nothing itself."""
    seen = views()
    problems, unread = ([f'{name} ({view["machine"]}): {told}' for name, view in seen.items() for told in tell(view)] for tell in (not_well, parts_not_read))
    print('\n  - '.join(['Not well:', *problems]) if problems else 'Nothing read is wrong, but not everything was read.' if unread else 'All is well.')
    if unread:
        print('\n  - '.join(['Not read, so what is said of it may be old or missing:', *unread]))
    if wait := last_wait():
        print(f'The overseer\'s last wait on record ended {ago(wait["ended"])} (by {wait.get("ended_by")}, as {wait.get("overseer") or "no name"}). '
              f'A wait lasts at most {WAIT_MINUTES[-1]} minutes unless told otherwise.')
    else:
        print('No wait of an overseer is on record.')
    for name, view in seen.items():
        if not view.get('error'):
            print(f'{name} ({view["machine"]}): {run_line(view)}')


def kill(p, by=signal.SIGTERM):
    """Signal a process this bridge started and all in its group. One that has ended is no error: until it is waited for,
    Linux signals it all the same and macOS says EPERM. EPERM for one that still runs is a denial, and is raised."""
    try:
        os.killpg(p.pid, by)
    except ProcessLookupError:
        pass
    except PermissionError as denied:
        try:
            p.wait(timeout=KILL_GRACE)
        except subprocess.TimeoutExpired:
            raise denied from None


def ignore_stops():
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    signal.signal(signal.SIGHUP, signal.SIG_IGN)


def wait(minutes=None, overseer=None, before_names=False):
    """Watch for a wake, print it and record it, however it ended. Exits 0 whatever happens.
    before_names marks a wait command from when the bridge counted generations: its overseer has no name, so it is superseded."""
    minutes = wait_minutes(recent_wakes(), overseer) if minutes is None else max(1, minutes)
    record = dict(began=now(), ended=None, minutes=minutes, overseer=overseer, ended_by=None, machines={}, text='')
    cursors, told, lock = {}, {}, None
    try:
        lock = hold_wait_lock(overseer) if overseer else None
        cursors, told = watch(record, minutes, overseer, before_names)
    except Exception as e:
        fail(record, e)
    except BaseException:
        record.update(ended=now(), ended_by='stopped')
        raise
    finally:
        ignore_stops()
        try:
            keep(record, cursors, told)
        except Exception as e:
            print(f'wait not recorded: {e}', file=sys.stderr, flush=True)
        if lock:
            lock.close()


def watch(record, minutes, overseer, before_names):
    """Block on every machine's news at once, reading their standing faults now and then, and print what woke it.
    Returns the cursors to move and the faults told, by machine."""
    procs, outcome, done = {}, {}, queue.Queue()

    def stop_children(*_):
        ignore_stops()
        for p in procs.values():
            kill(p)
        try:
            if not record['ended'] and (missed := {name: value for name, (state, value) in outcome.items() if state == 'unreachable'} | unreachable):
                end(record, 'stopped', '\n'.join(['stopped by a signal. It could not reach:',
                                                  *(f'  {name} ({host(name, every[name])}): {reason}' for name, reason in missed.items())]))
        finally:
            sys.exit(0)

    every, unreachable = machines(), {}
    signal.signal(signal.SIGTERM, stop_children)
    signal.signal(signal.SIGHUP, stop_children)
    cursors = read(BASE/'cursors.json')
    record['machines'] = {name: dict(host=host(name, command), cursor_before=cursors.get(name), cursor_after=cursors.get(name),
                                     state='not_asked', items=[], new_faults=[], cleared_faults=[]) for name, command in every.items()}
    if before_names:
        try:
            by = attended_by(status())
        except Exception:
            by = None
        end(record, 'superseded', superseded_line(by))
        return {}, {}
    began = time.monotonic()
    already_told = read(BASE/'faults.json')
    woke, seen, by, slow_looks, opened = False, None, None, {}, {}

    def collect(name, p):
        out, err = p.communicate()
        done.put((name, p, out, err))

    def settle(name, state, value):
        outcome[name] = (state, value)
        record['machines'][name] |= dict(state=state) | (
            dict(items=value.get('items') or []) if state == 'news' else dict(error=value) if state in ('unreachable', 'news_error') else {})

    def failure(name, reason, kind='unreachable'):
        nonlocal woke
        settle(name, kind, reason)
        if failure_key(name, kind, reason) not in already_told.get(name, []):
            woke = True

    def ask(name, limit, waits_as):
        args = [*every[name], 'news', '--json', '--wait', f'{limit}m'] + (['--after', cursors[name]] if cursors.get(name) else [])
        args += ['--attended-by', waits_as] if waits_as else []
        try:
            procs[name] = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                           text=True, start_new_session=True)
        except OSError as e:
            failure(name, unreachable_reason(name, e))
            return
        record['machines'][name]['state'] = 'stopped'
        threading.Thread(target=collect, args=(name, procs[name]), daemon=True).start()

    def ask_again(name, waits_as):
        if name in procs:
            kill(procs.pop(name))
        ask(name, max(1, math.ceil((began + minutes*MINUTE - time.monotonic())/MINUTE)), waits_as)

    for name in every:
        ask(name, minutes, overseer)

    def attend_opened(looked):
        """Attend each run that opened since this overseer took over and that nobody attends, and return their machines.
        A machine that cannot be read may hold the name of a later overseer, so then a run that was read must still name this one."""
        fresh = {name: every[name] for name, view in looked.items() if going(view) and not attended_by(view)}
        if not overseer or not fresh or replaced_by(overseer, looked):
            return []
        if len(looked) < len(every) or any(view.get('error') for view in looked.values()):
            if not any(going(view) and attended_by(view) == overseer for view in looked.values()):
                opened.update(dict.fromkeys(fresh, 'its run opened and is not attended: a machine that may name a later overseer could not be read'))
                return []
        missed = attend_all(overseer, fresh)
        opened.update({name: f'its run opened and could not be attended: {missed[name]}' if name in missed else 'its run opened and this overseer attends it now' for name in fresh})
        return [name for name in fresh if name not in missed]

    def asks_anew(name, said_by=None):
        """Ask for this machine's news again when only how it was asked stood in the way: its run ended and still names whoever attended it last,
        or a run opened that nobody attended. Also finds out whether this overseer has been replaced, for which said_by, the name its news gave,
        counts when the local machine gives no status and no other run names this overseer."""
        nonlocal by
        looked = statuses(every)
        by = replaced_by(overseer, looked)
        if not by and name == 'local' and looked[name].get('error') and not any(going(s) and attended_by(s) == overseer for s in looked.values()):
            by = said_by
        if by:
            return False
        if said_by and not looked[name].get('error') and not going(looked[name]):
            ask_again(name, None)
            return True
        if name in attend_opened(looked):
            ask_again(name, overseer)
            return True
        return False

    def reachable():
        return {name: command for name, command in every.items() if outcome.get(name, ('',))[0] != 'unreachable'}

    def look():
        nonlocal slow_looks, unreachable
        looked = views(every=asked) if (asked := reachable()) else {}
        unreachable = {name: view['error'] for name, view in looked.items() if view.get('unreachable')}
        slow_looks = {name: slow_looks.get(name, 0) + 1 for name, view in looked.items() if view.get('slow')}
        return looked

    def news_of(seen):
        told = read(BASE/'faults.json')
        changes, updated = {}, {}
        for name in every:
            before, view = told.get(name, []), seen.get(name, {})
            new, cleared = machine_fault_news(name, before, outcome.get(name, (None, None)), view, slow_looks.get(name, 0))
            changes[name] = new, cleared
            if new or cleared or view.get('faults') is not None:
                updated[name] = [key for key in before if key not in cleared] + [f['key'] for f in new]
        return changes, updated

    deadline = began + minutes*MINUTE + NEWS_GRACE
    next_look = began + FAULTS_EVERY
    try:
        while procs and not woke and not by and time.monotonic() < deadline:
            if time.monotonic() >= next_look:
                looked = look()
                next_look = time.monotonic() + FAULTS_EVERY
                if by := replaced_by(overseer, looked) if overseer else None:
                    break
                for name in attend_opened(looked):
                    if name in procs:
                        ask_again(name, overseer)
                changes, _ = news_of(looked)
                if any(new for new, _ in changes.values()):
                    woke, seen = True, looked
                    break
            try:
                name, p, out, err = done.get(timeout=max(.1, min(5, deadline - time.monotonic(), next_look - time.monotonic())))
            except queue.Empty:
                continue
            if procs.get(name) is not p:
                continue
            del procs[name]
            code = p.returncode
            try:
                news = json.loads(out)
                if code or not isinstance(news, dict):
                    raise ValueError('news did not print an object')
                if news.get('superseded_by'):
                    if not asks_anew(name, news['superseded_by']):
                        settle(name, 'superseded', news['superseded_by'])
                    continue
                settle(name, 'news', news)
                woke = woke or bool(news.get('woke'))
            except ValueError:
                if overseer and code != 255 and asks_anew(name):
                    continue
                reason = (last_error(err) or out or f'exit {code}').strip()[-400:]
                failure(name, reason, 'unreachable' if code == 255 else 'news_error')
    finally:
        timed_out = not woke and not by and time.monotonic() >= deadline
        for name, p in procs.items():
            kill(p)
            if seen and seen.get(name, {}).get('unreachable'):
                failure(name, seen[name]['error'])
            elif timed_out:
                failure(name, 'No answer before the deadline.')
            else:
                settle(name, 'stopped', None)
    if by:
        end(record, 'superseded', superseded_line(by))
        return {}, {}
    if not woke and all(o[0] in ('unreachable', 'news_error', 'superseded') for o in outcome.values()):
        time.sleep(max(0, began + minutes*MINUTE - time.monotonic()))
    with ThreadPoolExecutor(1) as beside:
        trended = beside.submit(trends, reachable())
        if seen is None:
            seen = look()
            attend_opened(seen)
        trend = trended.result()
    faults, updated = news_of(seen)
    has_news = any(o[0] == 'news' and o[1].get('woke') for o in outcome.values())
    woke = has_news or any(new for new, _ in faults.values())
    for name, (new, cleared) in faults.items():
        record['machines'][name] |= dict(new_faults=new, cleared_faults=cleared)
    for name, view in seen.items():
        if view.get('error'):
            record['machines'][name]['faults_error'] = view['error']
    lines = []
    for name, command in every.items():
        kind, value = outcome[name]
        new, cleared = faults[name]
        items = [i for i in value.get('items') or [] if isinstance(i, dict)] if kind == 'news' else []
        lines.append(f'{name} ({host(name, command)}):')
        if name in opened:
            lines.append(f'  {opened[name]}')
        if kind == 'superseded':
            lines.append(f'  its news is not read: {value} attends its run, not {overseer} (its cursor stays put). '
                         f'While a run is open there, take it over with: {shlex.join([*command, "attend", overseer])}')
        elif kind == 'stopped':
            lines.append('  no news yet (stopped when something else ended the wait; its cursor stays put)')
        elif not (items or new or cleared):
            lines.append('  nothing new')
        if kind != 'unreachable' and seen.get(name, {}).get('error'):
            lines.append(f'  standing faults not read: {seen[name]["error"]}')
        lines.extend(f'  not read: {unread}' for unread in parts_not_read(seen.get(name, {})))
        if unsure := [key for key in updated.get(name, []) if key in seen.get(name, {}).get('faults_not_judged', [])]:
            lines.append(f'  told before and may still stand, since what shows it was not read: {", ".join(unsure)}')
        wake = [i for i in items if i.get('tier') == 'wake'] + [dict(at=f.get('since'), kind='fault '+f['key'], says=f.get('reason', '')) for f in new]
        summary = [i for i in items if i.get('tier') != 'wake'] + [dict(kind='fault '+key, says='cleared') for key in cleared]
        for tier, chosen in (('wake', wake), ('summary', summary)):
            if chosen:
                lines.append(f'  {tier}:')
                lines.extend(describe(i) for i in chosen)
        read_there = trend.get(name, {})
        if 'trend' not in read_there and (not read_there or seen.get(name, {}).get('unreachable')):
            read_there = dict(trend_error='its factory did not answer')
        lines.extend(trend_lines(read_there))
    if by := superseded_now(overseer):
        end(record, 'superseded', superseded_line(by))
        return {}, {}
    lines.append('woke: news' if woke else 'woke: time')
    end(record, 'news' if has_news else 'fault' if woke else 'time', '\n'.join(lines))
    return {name: o[1]['cursor'] for name, o in outcome.items() if o[0] == 'news' and o[1].get('cursor')}, updated


def trend_lines(read):
    if 'trend_error' in read:
        return [f'  trend not read: {read["trend_error"]}']
    return ['  trend:', *(f'    {line}' for line in read['trend'].splitlines())]


def in_tier(items, wake):
    return [i for i in items if (i.get('tier') == 'wake') == wake]


def replayed_text(command, items):
    """What wait prints for one machine's news when no fault is new or cleared, without the trend, which is not recorded."""
    lines = [f'local ({host("local", command)}):'] + ([] if items else ['  nothing new'])
    for tier in ('wake', 'summary'):
        if chosen := in_tier(items, tier == 'wake'):
            lines += [f'  {tier}:', *map(describe, chosen)]
    return '\n'.join(lines + ['woke: news' if in_tier(items, True) else 'woke: time', guide_line()])


def first_wake(read_to, clock, limit):
    """When a wait begun at clock would have ended, and the news it would have told.
    An earlier reading can hold a question that was answered before a later one, so each earlier wake is looked past in turn.
    --upto leaves out its own instant, so an item is read one tick after its time."""
    tick = dt.timedelta(milliseconds=1)
    ended, upto, news = limit, limit, read_to(limit)
    while True:
        for at in sorted({max(instant(i['at']), clock) for i in in_tier(news['items'], True)}):
            if at + tick < upto and in_tier((earlier := read_to(at + tick))['items'], True):
                ended, upto, news = at, at + tick, earlier
                break
        else:
            return ended, news


def replay(factory, state, start, to):
    if not (state/'state.db').is_file():
        raise ValueError(f'{state} holds no state.db. Give a copy of a factory\'s state directory.')
    command = [str(Path(factory).resolve())]

    def read_to(upto, after=None):
        return json.loads(run(*command, 'news', '--json', '--state-dir', str(state.resolve()),
                              *(['--after', after] if after else []), '--upto', utc(upto), timeout=300))

    print('Faults from status are not replayed, since status is not recorded. Nor is the trend, nor a question or a break that ended '
          'before its wait\'s limit, unless another item woke that wait first.', flush=True)
    clock, cursor, history = start, read_to(start)['cursor'], []
    while clock < to:
        minutes = wait_minutes(history)
        limit = clock + dt.timedelta(minutes=minutes)
        ended, news = first_wake(lambda upto: read_to(upto, cursor), clock, min(limit, to))
        items = news['items']
        woke = bool(in_tier(items, True))
        for lost in news.get('not_as_of') or []:
            if lost.get('what') == 'lane_left_down':
                print(f'not replayed: {lost["lane"]} was left down at {lost["at"]} and brought back since: {lost["why"]}', file=sys.stderr, flush=True)
        if not woke and limit > to:
            break
        history.append(dict(began=utc(clock), ended=utc(ended), minutes=minutes, overseer=None, ended_by='news' if woke else 'time',
                            machines=dict(local=dict(host=host('local', command), cursor_before=cursor, cursor_after=news['cursor'],
                                                     state='news', items=items, new_faults=[], cleared_faults=[])),
                            text=replayed_text(command, items)))
        print(json.dumps(history[-1]), flush=True)
        clock, cursor = ended, news['cursor']


def remote(host, directory, program, *args):
    line = 'cd ' + shlex.quote(directory) + ' && exec ' + ' '.join(shlex.quote(x) for x in (program, *args))
    os.execvp('ssh', ['ssh', '-n', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=15', '--', host, line])


def install(target=None):
    target = Path(target or Path.home()/'.local/share/wf-t3').expanduser()
    target.mkdir(parents=True, exist_ok=True)
    old = target/'bridge.py'
    if old.exists() and old.resolve() != Path(__file__).resolve():
        backup = target/f'bridge.py.bak-{dt.date.today().isoformat()}'
        if not backup.exists():
            shutil.copy2(old, backup)
            print(f'kept the old bridge as {backup}')
    sources = {'bridge.py': HERE/'bridge.py', 'test_bridge.py': HERE/'test_bridge.py', 'overseer.md': guide_path()}
    for name, source in sources.items():
        if source.resolve() == (target/name).resolve():
            continue
        tmp = target/(name+'.new')
        shutil.copy2(source, tmp)
        tmp.replace(target/name)
        print(f'installed {target/name}')


if __name__ == '__main__':
    argv = sys.argv[1:]
    if argv[:1] in (['-h'], ['--help']) or not argv:
        print(__doc__)
    elif argv[0] == 'install':
        install(*argv[1:2])
    elif argv[0] == 'outside-check':
        parser = argparse.ArgumentParser(prog='bridge.py outside-check')
        parser.add_argument('root')
        parser.add_argument('factory')
        a = parser.parse_args(argv[1:])
        outside_check(a.root, a.factory)
    elif argv[0] == 'remote':
        if len(argv) < 4:
            sys.exit('usage: bridge.py remote HOST DIR PROGRAM [ARGS...]')
        remote(*argv[1:])
    elif argv[0] == 'wait':
        parser = argparse.ArgumentParser(prog='bridge.py wait')
        parser.add_argument('root')
        parser.add_argument('factory')
        parser.add_argument('--minutes', type=int, help='Override the wait limit, which doubles from 20 minutes to 110 after time wakes. Allow the command itself 7 minutes more.')
        parser.add_argument('--attended-by', metavar='NAME')
        parser.add_argument('--generation', help=argparse.SUPPRESS)
        a = parser.parse_args(argv[1:])
        setup(a.root, a.factory)
        wait(a.minutes, a.attended_by, before_names=a.generation is not None)
    elif argv[0] == 'waiting':
        parser = argparse.ArgumentParser(prog='bridge.py waiting')
        parser.add_argument('root')
        parser.add_argument('factory')
        parser.add_argument('--attended-by', metavar='NAME', required=True)
        a = parser.parse_args(argv[1:])
        setup(a.root, a.factory)
        print(waiting(a.attended_by))
    elif argv[0] == 'wakes':
        parser = argparse.ArgumentParser(prog='bridge.py wakes')
        parser.add_argument('root')
        parser.add_argument('factory')
        parser.add_argument('--since', type=moment, metavar='TIME')
        a = parser.parse_args(argv[1:])
        setup(a.root, a.factory)
        wakes(a.since)
    elif argv[0] == 'report':
        parser = argparse.ArgumentParser(prog='bridge.py report')
        parser.add_argument('root')
        parser.add_argument('factory')
        a = parser.parse_args(argv[1:])
        setup(a.root, a.factory)
        report()
    elif argv[0] == 'replay':
        parser = argparse.ArgumentParser(prog='bridge.py replay')
        parser.add_argument('factory')
        parser.add_argument('state', type=Path, metavar='STATE-COPY')
        parser.add_argument('--from', dest='start', type=moment, metavar='TIME', required=True)
        parser.add_argument('--to', type=moment, metavar='TIME', required=True)
        a = parser.parse_args(argv[1:])
        if a.start >= a.to:
            parser.error('--from must be before --to')
        try:
            replay(a.factory, a.state, a.start, a.to)
        except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as e:
            sys.exit(f'replay stopped: {e}')
    else:
        setup(argv[0], argv[1])
        serve()
