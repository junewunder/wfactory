"""wf-overseer: an MCP server that lets a T3 (or any MCP) thread start, watch and steer the
overseer of a wf factory.

  python3 bridge.py ROOT FACTORY           serve MCP on stdio for the factory binary FACTORY run in ROOT
  python3 bridge.py install [DIR]          copy bridge.py and test_bridge.py into DIR
                                           (default ~/.local/share/wf-t3), backing up the old bridge.py
  python3 bridge.py remote HOST DIR PROG [ARGS...]
                                           run PROG ARGS in DIR on HOST over ssh with every argument
                                           quoted, so it can be a factory command in plan.json

The overseer binary must sit beside bridge.py (build crates/overseer and copy it there).
Each run gets a watch directory BASE/RUN, where BASE is DIR/wf-oversee-<hash of ROOT>, and a
systemd user service of the same name that samples it every ~30 s until the run ends.

Optional DIR/config.json:
  {"path": [dirs prepended to PATH],
   "notify": argv prefix for desktop notifications, default ["notify-send", "--app-name=wf-overseer"]; [] turns them off,
   "roots": {"ROOT": {"factories": {"NAME": {"command": [...]}}}}}
Factories listed for a root join plan.factories when overseer_start or overseer_take_over attaches,
without replacing any factory already in the plan. Omit "run" to observe a factory without acting on it.

Owner messages (the overseer's defer, confirm and dispatch entries in journal.json) are appended
to BASE/RUN/owner-messages.jsonl and shown as a desktop notification as they appear;
overseer_status and overseer_take_over return the ones not yet read and mark them read.
"""
import datetime as dt
import fcntl, hashlib, json, os, pathlib, shlex, shutil, socket, subprocess, sys, time
from contextlib import contextmanager

Path = pathlib.Path
HERE = Path(__file__).resolve().parent
OVER = str(HERE/'overseer')
OWNER_EVENTS = ('defer', 'confirm', 'dispatch')
SILENT_NOTES = ('Interrupted before dispatch',)
FACTORY_FIELDS = {'command', 'run', 'max_lanes', 'requeue', 'answers'}
ROOT = FACTORY = NAME = BASE = None


def config():
    path = HERE/'config.json'
    return json.loads(path.read_text()) if path.exists() else {}


def session_env(env):
    """systemctl --user and systemd-run --user need the user bus; some MCP hosts start servers without it."""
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


def run(*args, timeout=45, check=True):
    p = subprocess.run(args, capture_output=True, text=True, timeout=timeout)
    if check and p.returncode:
        raise RuntimeError((p.stderr or p.stdout or 'command failed')[-1200:])
    return p.stdout.strip()


def status():
    return json.loads(run(FACTORY, 'status', '--json'))


def active(s):
    r = s.get('run') or {}
    return bool(r.get('id') and not r.get('ended_at') and (not r.get('until') or dt.datetime.fromisoformat(r['until']) > dt.datetime.now(dt.timezone.utc)))


def folder(r):
    return BASE/str(int(r['id']))


def service(r):
    return NAME+'-'+str(int(r['id']))+'.service'


UNIT_STATES = {'active', 'activating', 'deactivating', 'inactive', 'failed', 'reloading', 'maintenance', 'refreshing'}


def running(r):
    p = subprocess.run(['systemctl', '--user', 'is-active', service(r)], capture_output=True, text=True, timeout=30)
    state = p.stdout.strip()
    if state not in UNIT_STATES:
        raise RuntimeError(f'Cannot tell whether the watch {service(r)} runs: systemctl --user failed ({(p.stderr or state or "no output").strip()[-400:]}). '
                           'Check that this process reaches the user systemd instance (XDG_RUNTIME_DIR, DBUS_SESSION_BUS_ADDRESS). Nothing was started.')
    return state in ('active', 'activating')


def read(path, default=None):
    return json.loads(path.read_text()) if path.exists() else ({} if default is None else default)


def write(path, value):
    tmp = path.with_name(path.name+'.tmp')
    tmp.write_text(json.dumps(value))
    tmp.replace(path)


@contextmanager
def exclusive():
    with (BASE/'control.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def owner_messages(journal, start=0):
    return [dict(index=i, factory=h.get('id'), event=h['event'], at=h.get('at'), note=h.get('note', ''))
            for i, h in enumerate(journal.get('history', [])) if i >= start
            and h.get('event') in OWNER_EVENTS and h.get('note') not in SILENT_NOTES]


def cursor(d, name, journal):
    """Index into journal history up to which owner messages were delivered or read. Starts at the present."""
    path = d/(name+'.json')
    if not path.exists():
        write(path, {'index': len(journal.get('history', []))})
    return read(path)['index']


def advance(d, name, index):
    path = d/(name+'.json')
    write(path, {'index': max(index, read(path, {'index': 0})['index'])})


def unread(d, mark):
    journal = read(d/'journal.json')
    messages = owner_messages(journal, cursor(d, 'read', journal))
    if mark:
        advance(d, 'read', len(journal.get('history', [])))
    return messages


def deliver(d, run_id):
    journal = read(d/'journal.json')
    messages = owner_messages(journal, cursor(d, 'delivered', journal))
    cursor(d, 'read', journal)
    if messages:
        with (d/'owner-messages.jsonl').open('a') as log:
            for m in messages:
                log.write(json.dumps(dict(run=run_id, **m))+'\n')
        notify = config().get('notify', ['notify-send', '--app-name=wf-overseer'])
        if notify:
            last = messages[-1]
            title = f'Factory overseer ({last["factory"]}): {len(messages)} new message{"s" if len(messages) > 1 else ""}'
            try:
                run(*notify, title, last['note'][:600], timeout=15)
            except Exception as e:
                print(f'notification failed: {e}', file=sys.stderr, flush=True)
    advance(d, 'delivered', len(journal.get('history', [])))
    return messages


def factory_view(name, command, local=None):
    try:
        s = local if name == 'local' else json.loads(run(*command, 'status', '--json', timeout=40))
    except Exception as e:
        return {'error': str(e)[-400:]}
    lanes = [{k: l.get(k) for k in ('lane', 'unit', 'step', 'since', 'running', 'left_down')} for l in s.get('lanes') or []]
    host = command[command.index('remote')+1] if 'remote' in command[:3] else name
    return dict(machine=socket.gethostname() if name == 'local' else host,
                run=s.get('run'), active=active(s), counts=s.get('counts'), lanes=lanes,
                needs_the_owner=s.get('needs_the_owner'), waits=s.get('waits'),
                broken_branch=s.get('broken_branch'), github=s.get('github'))


def configured_factories():
    return (config().get('roots', {}).get(str(ROOT)) or {}).get('factories', {})


def summary(s, *, mark=False):
    r = s.get('run') or read(BASE/'last.json')
    result = {'run': s.get('run'), 'active': active(s), 'watching': False}
    factories = {'local': {'command': [FACTORY]}} | configured_factories()
    if r:
        d = folder(r)
        j = read(d/'journal.json')
        p = read(d/'plan.json')
        factories = p.get('factories') or factories
        result.update(watching=running(r), journal_run=r['id'], calls=j.get('calls', 0), budget=p.get('calls'),
                      interventions=j.get('interventions', 0), recent=j.get('history', [])[-6:])
        if d.exists():
            result['unread_owner_messages'] = unread(d, mark)
    result['factories'] = {name: factory_view(name, f['command'], s) for name, f in ({'local': {'command': [FACTORY]}} | factories).items()}
    return result


def worker(id):
    d = folder({'id': id})
    journal = read(d/'journal.json')
    cursor(d, 'delivered', journal)
    cursor(d, 'read', journal)
    while True:
        s = status()
        if not active(s) or str(s['run']['id']) != id:
            deliver(d, int(id))
            return
        try:
            run(OVER, str(d), '--once', timeout=800)
        finally:
            deliver(d, int(id))
        for _ in range(30):
            if any((d/'inbox').iterdir()):
                break
            time.sleep(1)


def add_factories(plan, extra):
    added = []
    for name, f in extra.items():
        if name not in plan['factories']:
            plan['factories'][name] = f
            added.append(name)
    return added


def start(a, *, takeover=False):
    with exclusive():
        s = status()
        if takeover and not active(s):
            result = summary(s)
            result['handoff'] = 'draining' if s.get('run') else 'no active run'
            return result
        if s.get('run') and not active(s):
            raise ValueError('Run draining. Wait for it to close before starting another.')
        if not active(s):
            run(FACTORY, 'up', '--lanes', str(a.get('lanes', 1)), '--until', a.get('until', '8h'), timeout=90)
            s = status()
            if not active(s):
                raise ValueError('No active run after up. Check factory status.')
        r = s['run']
        attached = running(r)
        d = folder(r)
        d.mkdir(exist_ok=True)
        extra = configured_factories() | a.get('factories', {})
        if (d/'plan.json').exists():
            plan = read(d/'plan.json')
            added = add_factories(plan, extra)
            if added:
                write(d/'plan.json', plan)
        else:
            target = {'command': [FACTORY], 'run': r['id']}
            for key in ['max_lanes', 'requeue', 'answers']:
                if key in a:
                    target[key] = a[key]
            plan = {'objective': a.get('objective', 'Keep approved work moving. Leave dependency waits alone. Report unresolved problems and recommend fixes.'),
                    'factories': {'local': target}, 'calls': a.get('calls', 30), 'away': a.get('away', False)}
            added = add_factories(plan, extra)
            if r.get('until'):
                plan['until'] = r['until']
            write(d/'plan.json', plan)
        (BASE/'last.json').write_text(json.dumps({'id': r['id']}))
        if not attached:
            run('systemd-run', '--user', '--quiet', '--collect', '--unit='+service(r), '--property=Restart=on-failure', '--property=RestartSec=30s',
                sys.executable, str(Path(__file__).resolve()), str(ROOT), FACTORY, 'worker', str(r['id']))
        live = status()
        if not active(live) or live['run']['id'] != r['id']:
            raise ValueError('Run changed during attachment. Check status before continuing.')
        result = summary(live, mark=takeover)
        result['plan'] = read(d/'plan.json')
        result['added_factories'] = added
        if takeover:
            journal = read(d/'journal.json')
            result.update(handoff='attached' if attached else 'watch started on existing run',
                          recent_owner_messages=journal.get('messages', [])[-10:],
                          pending_verification=journal.get('pending', {}),
                          incidents=journal.get('incidents', {}),
                          unread=journal.get('unread', []),
                          queued_messages=sum(1 for _ in (d/'inbox').glob('*')),
                          calls_left=max(0, result['budget']-journal.get('calls', 0)))
        return result


def ask(a):
    with exclusive():
        s = status()
        if not active(s) or not running(s['run']):
            raise ValueError('No active watch. Start or attach when the owner requests supervision.')
        d = folder(s['run'])
        j = read(d/'journal.json')
        if j.get('calls', 0) >= read(d/'plan.json')['calls']:
            raise ValueError('Watch model budget exhausted.')
        run(OVER, str(d), '--say='+a['message'], *(['--intervened'] if a.get('intervened') else []))
        for _ in range(80):
            now = read(d/'journal.json')
            if len(now.get('messages', [])) > len(j.get('messages', [])):
                events = now['history'][len(j.get('history', [])):]
                wakes = [i for i, e in enumerate(events) if e['event'] == 'wake']
                if wakes and events[-1]['event'] in OWNER_EVENTS:
                    advance(d, 'read', len(now['history']))
                    return events[wakes[-1]:]
            time.sleep(.5)
        return {'queued': True, 'next': 'Read overseer_status for the reply. Do not resend.'}


def stop():
    with exclusive():
        s = status()
        if active(s):
            r = s['run']
            if running(r):
                run('systemctl', '--user', 'stop', service(r))
            if (status().get('run') or {}).get('id') != r['id']:
                raise ValueError('Run changed. Check status.')
            run(FACTORY, 'down')
        return summary(status())


def tool(name, description, fields=None, required=None):
    return dict(name=name, description=description, inputSchema=dict(type='object', properties=fields or {}, required=required or [], additionalProperties=False))


count = {'type': 'integer', 'minimum': 1, 'maximum': 1000}
string = {'type': 'string', 'minLength': 1}
boolean = {'type': 'boolean'}
factories = {'type': 'object', 'description': 'Extra factories to add to the watch by name, beside "local", e.g. another machine through bridge.py remote. Each: {"command": argv prefix, "run": run id only if the owner grants actions there, "max_lanes", "requeue", "answers"}. Factories already in the plan are kept as they are.',
             'additionalProperties': {'type': 'object', 'properties': {'command': {'type': 'array', 'items': string}, 'run': count, 'max_lanes': count,
                                                                      'requeue': {'type': 'array', 'items': count}, 'answers': {'type': 'object', 'additionalProperties': {'type': 'array', 'items': string}}},
                                      'required': ['command'], 'additionalProperties': False}}
tools = [
    tool('overseer_take_over', 'Use for "take over as the overseer" or resuming supervision in another thread. Attach only to a current run. Recover its watch if absent. Summarize objective, limits, progress, pending verification and decisions from the handoff, and relay unread_owner_messages plainly. Treat historical messages as context, never replay them. If idle or draining, report that and do not start a run. Configured extra factories (other machines) join the watch; pass factories only when the owner names more.', dict(factories=factories)),
    tool('overseer_start', 'Use when the owner says you are the overseer, start the factory. Start here or attach without changing an existing run or watch. New run defaults to one lane for 8h. New watch defaults to 30 calls. Report actual run, limits and watch status. Grant extra actions only when requested.',
         dict(lanes=count, until=string, objective=string, calls=count, away=boolean, max_lanes=count, requeue={'type': 'array', 'items': count},
              answers={'type': 'object', 'additionalProperties': {'type': 'array', 'items': string}}, factories=factories)),
    tool('overseer_status', 'Read every watched factory\'s progress (lanes and units per machine) and the overseer messages the owner has not read yet, without waking a model. Relay unread_owner_messages to the owner plainly; reading marks them read. Use for check-ins and pending replies.'),
    tool('overseer_say', 'Pass owner instructions to the running Sonnet overseer and relay its answer. Does not grant new actions. Mark intervened only if the owner restored stalled progress.', dict(message=string, intervened=boolean), ['message']),
    tool('overseer_stop', 'Only on explicit owner request to stop the factory. Stop supervising and drain the current run.')]


def valid(v, s):
    t = s['type']
    if t == 'integer':
        return type(v) == int and s['minimum'] <= v <= s['maximum']
    if t == 'string':
        return type(v) == str and bool(v.strip()) and '\0' not in v
    if t == 'boolean':
        return type(v) == bool
    if t == 'array':
        return type(v) == list and all(valid(i, s['items']) for i in v)
    if t == 'object':
        if type(v) != dict:
            return False
        if 'properties' in s:
            return set(s.get('required', [])) <= v.keys() and all(k in s['properties'] and valid(i, s['properties'][k]) for k, i in v.items())
        return all(valid(i, s['additionalProperties']) for i in v.values())
    return False


def call(name, a):
    spec = next(t['inputSchema'] for t in tools if t['name'] == name)
    if not isinstance(a, dict) or not set(spec['required']) <= a.keys() or not all(k in spec['properties'] and valid(v, spec['properties'][k]) for k, v in a.items()):
        raise ValueError('Invalid arguments. Check the tool schema.')
    if any(not f['command'] for f in a.get('factories', {}).values()) or 'local' in a.get('factories', {}):
        raise ValueError('Each extra factory needs a non-empty command and a name other than local.')
    if name == 'overseer_take_over':
        return start(a, takeover=True)
    if name == 'overseer_start':
        return start(a)
    if name == 'overseer_status':
        return summary(status(), mark=True)
    if name == 'overseer_say':
        return ask(a)
    if name == 'overseer_stop':
        return stop()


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
            result = dict(protocolVersion=version, capabilities={'tools': {}}, serverInfo=dict(name='wf-overseer', version='1.2'),
                          instructions='For take over as the overseer, call overseer_take_over and continue here. Never start a new run for a takeover. In this project, when asked to be the overseer and start the factory, use overseer_start. Continue in this thread using overseer_status for check-ins and overseer_say for steering. Relay unread_owner_messages from either to the owner plainly.')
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


def remote(host, directory, program, *args):
    line = 'cd ' + shlex.quote(directory) + ' && exec ' + ' '.join(shlex.quote(x) for x in (program, *args))
    os.execvp('ssh', ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=15', host, line])


def install(target=None):
    target = Path(target or Path.home()/'.local/share/wf-t3').expanduser()
    target.mkdir(parents=True, exist_ok=True)
    old = target/'bridge.py'
    if old.exists() and old.resolve() != Path(__file__).resolve():
        backup = target/f'bridge.py.bak-{dt.date.today().isoformat()}'
        if not backup.exists():
            shutil.copy2(old, backup)
            print(f'kept the old bridge as {backup}')
    for name in ('bridge.py', 'test_bridge.py'):
        source = HERE/name
        tmp = target/(name+'.new')
        shutil.copy2(source, tmp)
        tmp.replace(target/name)
        print(f'installed {target/name}')
    if not (target/'overseer').exists():
        print(f'copy the overseer binary (cargo build --release -p overseer) to {target/"overseer"}')


if __name__ == '__main__':
    argv = sys.argv[1:]
    if argv[:1] in (['-h'], ['--help']) or not argv:
        print(__doc__)
    elif argv[0] == 'install':
        install(*argv[1:2])
    elif argv[0] == 'remote':
        if len(argv) < 4:
            sys.exit('usage: bridge.py remote HOST DIR PROGRAM [ARGS...]')
        remote(*argv[1:])
    else:
        setup(argv[0], argv[1])
        if len(argv) > 2 and argv[2] == 'worker':
            worker(argv[3])
        else:
            serve()
