"""End-to-end test of bridge.py against fake factories, with the real overseer binary and one real
model call (overseer_say). Run beside bridge.py and an overseer binary, or name the binary with WF_T3_OVERSEER.
The watch it starts is a systemd user service named after a temporary directory; the test stops it."""
import importlib.util, json, os, pathlib, shutil, socket, subprocess, sys, tempfile, time

HERE = pathlib.Path(__file__).resolve().parent
with tempfile.TemporaryDirectory() as tmp:
    root = pathlib.Path(tmp).resolve()
    shutil.copy(HERE/'bridge.py', root)
    shutil.copy(os.environ.get('WF_T3_OVERSEER') or HERE/'overseer', root)

    def program(path, text):
        path.write_text(text)
        path.chmod(0o700)

    program(root/'factory', """#!/bin/sh
case "$1" in
up) echo "$@" >> starts; touch running;;
status) if test -f running; then run='{"id":7,"lanes":1}'; else run=null;fi
echo '{"run":'"$run"',"needs_the_owner":{},"lanes":[],"counts":{}}';;
down) rm running;;
*) exit 1;;
esac
""")
    (root/'other').mkdir()
    program(root/'other'/'factory', """#!/bin/sh
test "$1 $2" = "status --json" || exit 1
echo '{"run":{"id":9,"lanes":1},"needs_the_owner":{},"lanes":[{"lane":"lane-1","unit":5,"running":true}],"counts":{"claimed":1}}'
""")
    (root/'bin').mkdir()
    program(root/'bin'/'ssh', """#!/bin/sh
for last; do :; done
echo "$last" >> "$(dirname "$0")/../ssh-lines"
exec sh -c "$last"
""")
    program(root/'notify', f"""#!/bin/sh
printf '%s\\n' "$@" >> {root}/notified
""")
    remote = [sys.executable, str(root/'bridge.py'), 'remote', 'fakehost', 'other', './factory']
    settings = {'path': [str(root/'bin')], 'notify': [str(root/'notify')]}
    (root/'config.json').write_text(json.dumps(settings))

    stripped = {k: v for k, v in os.environ.items() if k not in ('XDG_RUNTIME_DIR', 'DBUS_SESSION_BUS_ADDRESS')}
    argv = [sys.executable, str(root/'bridge.py'), str(root), str(root/'factory')]

    def server(env):
        return subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env)

    def call(p, name, error=False, **args):
        print(json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': 'tools/call', 'params': {'name': 'overseer_'+name, 'arguments': args}}), file=p.stdin, flush=True)
        r = json.loads(p.stdout.readline())['result']
        assert bool(r.get('isError')) == error, r
        return r['content'][0]['text'] if error else json.loads(r['content'][0]['text'])

    def watch_dir():
        return next(root.glob('wf-oversee-*'))/'7'

    p = server(stripped)
    others = []
    try:
        # (a) a host that hides the user bus from the server still reaches systemd
        assert call(p, 'take_over')['handoff'] == 'no active run'
        assert not (root/'starts').exists()
        assert not call(p, 'status')['active']
        started = call(p, 'start', calls=2)
        assert started['watching'] and started['added_factories'] == []
        assert call(p, 'start')['watching']
        assert (root/'starts').read_text().splitlines() == ['up --lanes 1 --until 8h']

        said = call(p, 'say', message='In one sentence, how many units are queued in this synthetic fixture?')
        print(said, flush=True)
        assert said['unread_owner_messages'] == [], 'nothing was unread before the say'
        reply = said['reply']
        assert reply[-1]['event'] == 'defer' and 'Could not complete' not in reply[-1]['note']
        status = call(p, 'status')
        assert status['calls'] == 1
        assert status['unread_owner_messages'] == [], 'a reply relayed by overseer_say is already read'
        assert status['factories']['local']['machine'] == socket.gethostname()

        # (b) the watch service delivers owner messages without anyone asking
        log = watch_dir()/'owner-messages.jsonl'
        for _ in range(60):
            if log.exists() and (root/'notified').exists():
                break
            time.sleep(1)
        delivered = [json.loads(l) for l in log.read_text().splitlines()]
        assert [m['note'] for m in delivered] == [reply[-1]['note']] and delivered[0]['run'] == 7 and delivered[0]['factory'] == 'local'
        assert reply[-1]['note'][:600] in (root/'notified').read_text()

        # (c) take-over adds configured factories, and status shows each machine's lanes
        settings['roots'] = {str(root): {'factories': {'other': {'command': remote}}}}
        (root/'config.json').write_text(json.dumps(settings))
        first = p
        p = server(stripped)
        others.append(first)
        handoff = call(p, 'take_over')
        assert handoff['handoff'] == 'attached' and handoff['watching']
        assert handoff['calls_left'] == 1 and handoff['run']['id'] == 7
        assert handoff['recent_owner_messages'] == ['In one sentence, how many units are queued in this synthetic fixture?']
        assert handoff['recent'][-1] == reply[-1]
        assert handoff['interventions'] == 0 and not handoff['pending_verification']
        assert handoff['added_factories'] == ['other']
        assert handoff['plan']['factories']['other'] == {'command': remote}, 'observation only: no run'
        assert handoff['plan']['factories']['local']['run'] == 7
        other = handoff['factories']['other']
        assert other['machine'] == 'fakehost' and other['run']['id'] == 9 and other['lanes'][0]['unit'] == 5, other
        assert "cd other && exec ./factory status --json" in (root/'ssh-lines').read_text()
        assert call(p, 'take_over', error=True, factories={'third': {'command': ['x']}}).startswith('Invalid arguments'), 'extra machines come only from config'
        settings['roots'][str(root)]['factories']['third'] = {'command': remote + ['--flag with space']}
        (root/'config.json').write_text(json.dumps(settings))
        third = call(p, 'take_over')
        assert third['added_factories'] == ['third'] and set(third['plan']['factories']) == {'local', 'other', 'third'}
        assert 'error' in third['factories']['third'], 'a factory that fails is reported, not fatal'
        assert "'--flag with space'" in (root/'ssh-lines').read_text()
        assert (root/'starts').read_text().splitlines() == ['up --lanes 1 --until 8h']

        # (a) a broken systemctl is an error, never "not running"
        broken = server(stripped | {'XDG_RUNTIME_DIR': str(root/'nowhere'), 'DBUS_SESSION_BUS_ADDRESS': 'unix:path='+str(root/'nowhere/bus')})
        others.append(broken)
        error = call(broken, 'take_over', error=True)
        assert 'systemctl --user failed' in error and 'Nothing was started' in error, error
        assert call(p, 'status')['watching']
    finally:
        assert not call(p, 'stop')['active']
        for q in [p] + others:
            q.stdin.close()
            q.wait()

    # (b) cursors: delivery and reading each see a message once, and skip silent history
    spec = importlib.util.spec_from_file_location('bridge_under_test', root/'bridge.py')
    bridge = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(bridge)
    d = root/'cursors'
    d.mkdir()
    history = [dict(id='local', event='wake', note='idle'), dict(id='local', event='defer', note='Needs you: one'),
               dict(id='other', event='defer', note='Interrupted before dispatch'), dict(id='other', event='confirm', note='Verified')]
    (d/'journal.json').write_text(json.dumps({'history': history[:1]}))
    assert bridge.deliver(d, 3) == [] and bridge.unread(d, True) == []
    (d/'journal.json').write_text(json.dumps({'history': history}))
    (root/'notified').unlink()
    assert [m['note'] for m in bridge.deliver(d, 3)] == ['Needs you: one', 'Verified']
    assert bridge.deliver(d, 3) == []
    assert len((d/'owner-messages.jsonl').read_text().splitlines()) == 2
    assert '2 new messages' in (root/'notified').read_text()
    assert [m['factory'] for m in bridge.unread(d, False)] == ['local', 'other']
    assert len(bridge.unread(d, True)) == 2 and bridge.unread(d, True) == []
print('test_bridge: all passed')
