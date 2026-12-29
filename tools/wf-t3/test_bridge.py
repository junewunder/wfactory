"""Test of bridge.py against fake factories, a fake ssh and a fake systemctl. Makes no model calls and
touches no real factory or service. Run it beside bridge.py and overseer.md, or from tools/wf-t3 in the repo."""
import datetime, faulthandler, fcntl, json, os, pathlib, re, shlex, shutil, signal, socket, subprocess, sys, tempfile, time, traceback
from concurrent.futures import ThreadPoolExecutor

from bridge import longest_wait, wait_minutes

# cargo xtask check ends this test after ten minutes: say before that which line it stands at.
faulthandler.dump_traceback_later(9*60)

HERE = pathlib.Path(__file__).resolve().parent
GUIDE = HERE/'overseer.md' if (HERE/'overseer.md').exists() else HERE.parent.parent/'docs'/'overseer.md'

# The echo of macOS's /bin/sh turns a backslash and an n into a line break, which breaks JSON. This fake asks for that echo
# on every machine, so that text passed through echo instead of cat or printf fails on Linux too.
FACTORY = """#!/bin/sh
shopt -s xpg_echo 2>/dev/null
me=$(basename "$(pwd)")
case "$1" in
status|news|attend|spent|goals) ;;
*) printf '%s\\0' "$@" >> actions;;
esac
case "$1" in
tracker|resize|goal-lane) echo "result from $me";;
up) if test -f in-flight; then
    cat in-flight
    echo "up changed nothing: units would be handed back as listed above" >&2
    exit 1
  fi
  echo "$@" >> starts; touch running;;
status) if test -f slow; then echo looked >> slow-looks; exec sleep 60; fi
  if test -p digest; then echo "beside status" > digest; fi
  if test -f partial; then partial=,$(cat partial); else partial=; fi
  if test -f until; then until=',"grace":1200000,"until":"'$(cat until)'"'; else until=; fi
  if test -f running; then run='{"id":7,"lanes":1'"$until"'}'; else run=null; fi
  if test -f faults; then faults=$(cat faults); else faults='[]'; fi
  if test -f silent-since; then silent='"'$(cat silent-since)'"'; else silent=null; fi
  if test -f attended-at; then since=',"attended_at":"'$(cat attended-at)'"'; else since=; fi
  if test -f attended && test -f running; then attended='{"by":"'$(cat attended)'","unattended_since":'"$silent$since"'}'; else attended=null; fi
  if test -f needs; then needs=$(cat needs); else needs='{}'; fi
  if test -f goal-lanes; then goal_lanes=$(cat goal-lanes); else goal_lanes='[]'; fi
  if test -f waiting; then waiting=$(cat waiting); else waiting='[]'; fi
  printf '%s\\n' '{"run":'"$run"',"attended":'"$attended"',"faults":'"$faults"',"needs_the_owner":'"$needs"',"waits":{"waiting":'"$waiting"'},"lanes":[{"lane":"lane-1","unit":5,"running":true}],"goal_lanes":'"$goal_lanes"',"counts":{"claimed":1}'"$partial"'}';;
goals) test "$*" = "goals digest" || exit 1
  if test -f digest-hangs; then sleep 60; fi
  if test -e digest; then cat digest; else
    echo "2026-12-19T01:58:30Z INFO opened" >&2
    echo "error: unrecognized subcommand 'goals'" >&2
    echo "Usage: factory" >&2
    exit 2
  fi;;
spent) echo "$@" >> spent-args
  if test -f hangs; then sleep 60; fi
  if test -f trend; then cat trend; else echo "2026-12-19T01:58:30Z INFO opened" >&2; echo "error: unrecognized subcommand 'trend'" >&2; echo >&2; echo "Usage: factory spent" >&2; exit 2; fi;;
down) if test -f down-fails; then echo "2026-12-19T01:58:30Z INFO opened" >&2; echo "error: the state cannot be written" >&2; exit 1; fi
  case "$*" in
  *--dry-run*) ;;
  *) echo down >> downs
    if test -f drains; then cp drains until; else rm -f running; fi
    if test -f lost-after-down; then touch disconnected; fi;;
  esac
  if test -f at-down; then cat at-down; else echo '{"in_flight":[]}'; fi;;
attend) test -f running || { echo "no run is open" >&2; exit 1; }; echo "$2" > attended;;
news) echo "$@" >> news-args
  name=; for word; do test "$last" = --attended-by && name=$word; last=$word; done
  superseded() { test -n "$name" && test -f attended && test "$(cat attended)" != "$name"; }
  if test -n "$name" && test -f running && ! test -f attended; then echo "nobody attends run 7 yet" >&2; exit 1; fi
  if superseded; then echo '{"after":"x","cursor":"'$me'-superseded","woke":false,"items":[],"superseded_by":"'$(cat attended)'"}'; exit 0; fi
  case "$*" in *--wait*) ;; *) echo '{"after":null,"cursor":"'$me'-0","woke":false,"items":[]}'; exit 0;; esac
  case "$(cat mode)" in
  refuse) echo "nobody attends run 8 yet, run attend $name first, then wait again" >&2; exit 1;;
  unreadable) attempt=$(wc -l < news-args)
    echo "2026-12-19T01:58:30.${attempt}Z INFO transition waiting_until=$attempt" >&2
    echo "error: cannot read stored news" >&2; exit 1;;
  move) mv ./factory ./moved; sleep 60;;
  disconnect) touch disconnected; sleep 60;;
  drop) : > slow-looks; while [ $(wc -l < slow-looks) -lt 3 ]; do sleep .1; done; echo "ssh: connection lost" >&2; exit 255;;
  summary) echo '{"after":"x","cursor":"'$me'-summary","woke":false,"items":[{"tier":"summary","kind":"landed","unit":36}]}';;
  wake) echo '{"after":"x","cursor":"'$me'-woke","woke":true,"items":[
    {"tier":"summary","kind":"landed","at":"2026-12-19T00:45:57.487Z","unit":36,"title":"Tidy the parser","says":"landed 4011d75"},
    {"tier":"wake","kind":"unit_stuck","at":"2026-12-19T01:58:30.493Z","unit":32,"title":"Share a callback","says":"cannot: still needs fixing after 3 rounds"},
    {"tier":"wake","kind":"unit_stuck","at":"2026-12-19T02:01:00Z","incident":41,"cause":"network","held_before":1,"says":"2 units are stuck","units":[
      {"unit":33,"title":"Rename the cache","why":"no route to host"},{"unit":34,"title":"Split the lexer","why":"timed out","stuck_again":{"actor":"factory","at":"2026-12-19T01:50:00Z","note":"passed"}}]}]}';;
  sleep) i=0; while [ $i -lt 300 ]; do sleep .2; i=$((i+1))
    if superseded; then echo '{"after":"x","cursor":"'$me'-superseded","woke":false,"items":[],"superseded_by":"'$(cat attended)'"}'; exit 0; fi; done;;
  big) printf '{"after":"x","cursor":"'$me'-big","woke":true,"items":['
    i=0; while [ $i -lt 1500 ]; do printf '{"tier":"summary","kind":"landed","at":"2026-12-19T00:45:57.487Z","unit":%d,"title":"A unit with a fairly long title for padding","says":"landed"},' $i; i=$((i+1)); done
    printf '{"tier":"wake","kind":"unit_stuck","at":"2026-12-19T01:58:30.493Z","unit":1,"says":"stuck"}]}';;
  *) if test "$(cat mode)" = late; then sleep 1; fi; echo '{"after":"x","cursor":"'$me'-quiet","woke":false,"items":[]}';;
  esac;;
*) exit 1;;
esac
"""

RECORDED = """#!/usr/bin/env python3
import datetime, json, pathlib, sys
here = pathlib.Path(__file__).parent
args = sys.argv[1:]
with (here/'asked').open('a') as asked:
    print(json.dumps(args), file=asked)
options = dict(zip(args[2::2], args[3::2]))
if args[:2] != ['news', '--json'] or not options.keys() <= {'--state-dir', '--after', '--upto'}:
    sys.exit('only news of the copy may be read')
ms = lambda at: round(datetime.datetime.fromisoformat(at).timestamp() * 1000)
upto = ms(options['--upto'])
after = int(options.get('--after', 0))
items = [e['item'] for e in json.loads(pathlib.Path(options['--state-dir'], 'state.db').read_text())
         if after < ms(e['item']['at']) < upto and ('answered' not in e or upto <= ms(e['answered']))]
print(json.dumps(dict(after=str(after), cursor=str(max(after, upto - 1)), woke=any(i['tier'] == 'wake' for i in items), items=items,
                      not_as_of=[dict(what='units_waiting')])))
"""

TOLD = """#!/bin/sh
case "$1" in news) cat told;; status) echo '{"faults":[]}';; spent) echo even;; esac
"""

EVEN = '  trend:\n    even\n'

SSH = """#!/bin/sh
for last; do :; done
for host; do test "$host" = "$last" && break; prev=$host; done
if test "$prev" = fakehost && test -f other/disconnected; then
  echo "ssh: connection lost" >&2; exit 255
fi
test "$prev" = downhost && { echo "ssh: connect to host downhost: No route to host" >&2; exit 255; }
exec sh -c "$last"
"""

SYSTEMCTL = """#!/bin/sh
here=$(dirname "$0")/..
case "$2" in
is-active) if test -f "$here/watch-active"; then echo active; else echo inactive; exit 3; fi;;
stop) echo "$3" >> "$here/stopped"; rm -f "$here/watch-active";;
esac
"""


def guide_line(folder):
    return f"guide: {folder/'overseer.md'} is the overseer's guide. If it is not in this conversation word for word, read it again before you act.\n"


def program(path, text):
    path.write_text(text)
    path.chmod(0o700)


def quiet_week(hourly_landings):
    elapsed, history = 0, []
    week = 7 * 24 * 60
    while elapsed < week:
        minutes = wait_minutes(history)
        assert 0 < minutes < 120, 'a background command may be given at most two hours'
        until = min(elapsed + minutes, week)
        items = [dict(kind='landed', tier='summary', unit=hour)
                 for hour in range(elapsed // 60 + 1, until // 60 + 1)] if hourly_landings else []
        history.append(dict(ended_by='time', minutes=minutes, machines=dict(local=dict(items=items, new_faults=[]))))
        elapsed = until
    assert len(history) <= 95, f'{len(history)} wakes in a quiet week: summary items must not reset the wait limit'
    assert [w['minutes'] for w in history[:5]] == [20, 40, 80, 110, 110]
    assert wait_minutes(history, 'next') == 20, 'a new overseer starts with a 20-minute wait'
    for ended_by in ('news', 'fault'):
        assert wait_minutes(history + [dict(ended_by=ended_by)]) == 20, f'{ended_by} must reset the wait limit'
    return max(w['minutes'] for w in history)


LONGEST = max(quiet_week(hourly_landings=False), quiet_week(hourly_landings=True))
TIMEOUTS = [int(ms) for ms in re.findall(r'`timeout: (\d+)`', GUIDE.read_text())]
assert len(TIMEOUTS) == 1, f'step 3 of the guide names the one `timeout: MILLISECONDS` to give the wait command, not {TIMEOUTS}'
assert longest_wait(LONGEST)*1000 < TIMEOUTS[0], \
    f'a wait of {LONGEST} minutes can print after {longest_wait(LONGEST)} seconds, past the guide\'s timeout of {TIMEOUTS[0]} ms: shorten WAIT_MINUTES'
assert TIMEOUTS[0] <= 2*60*60*1000, 'Claude Code gives a background command at most two hours'


def at(clock):
    return f'2026-12-19T{clock}:00.000Z'


def happened(clock, tier, kind, answered=None, **fields):
    return dict(item=dict(tier=tier, kind=kind, at=at(clock), says=kind, **fields)) | ({'answered': at(answered)} if answered else {})


def replays():
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp).resolve()
        shutil.copy(HERE/'bridge.py', root)
        program(root/'recorded', RECORDED)
        program(root/'told-factory', TOLD)
        state = root/'state-copy'

        def replay(start, to):
            return subprocess.run([sys.executable, str(root/'bridge.py'), 'replay', str(root/'recorded'), str(state), '--from', at(start), '--to', at(to)],
                                  capture_output=True, text=True, timeout=60)

        def replayed(events, start, to):
            state.mkdir(exist_ok=True)
            (state/'state.db').write_text(json.dumps(events))
            done = replay(start, to)
            assert done.returncode == 0 and not done.stderr, done
            first, *lines = done.stdout.splitlines()
            assert 'Faults from status are not replayed, since status is not recorded' in first, first
            wakes = [json.loads(line) for line in lines]
            assert [w['began'] for w in wakes] == [at(start), *(w['ended'] for w in wakes[:-1])], 'each wait begins as the one before ends'
            local = [w['machines']['local'] for w in wakes]
            assert [m['cursor_before'] for m in local[1:]] == [m['cursor_after'] for m in local[:-1]], 'each cursor continues the one before'
            return wakes

        def ends(wakes):
            return [(w['ended'], w['ended_by'], w['minutes']) for w in wakes]

        refused = replay('00:00', '02:00')
        assert refused.returncode == 1 and 'holds no state.db' in refused.stderr and not state.exists() and not (root/'asked').exists(), refused

        landed, earlier, later = (happened(clock, 'summary', 'landed', unit=unit, title='Tidy the parser')
                                  for clock, unit in (('00:10', 36), ('00:35', 37), ('00:50', 38)))
        question = happened('00:40', 'wake', 'question_asked', answered='01:45', question='q:key', title='Which key?', waiting=2)
        before = happened('00:00', 'wake', 'unit_stuck', unit=1)
        before['item']['at'] = '2026-12-18T23:50:00.000Z'
        wakes = replayed([before, landed, earlier, question, later], '00:00', '01:30')
        assert ends(wakes) == [(at('00:20'), 'time', 20), (at('00:40'), 'news', 40), (at('01:00'), 'time', 20)], ends(wakes)
        told = [w['machines']['local']['items'] for w in wakes]
        assert told == [[landed['item']], [earlier['item'], question['item']], [later['item']]], told
        asked = [json.loads(line) for line in (root/'asked').read_text().splitlines()]
        assert asked and all(args[:4] == ['news', '--json', '--state-dir', str(state)] for args in asked), asked

        for wake in wakes + replayed([], '00:00', '00:30'):
            (root/'told').write_text(json.dumps(dict(cursor='x', woke=wake['ended_by'] == 'news', items=wake['machines']['local']['items'])))
            waited = subprocess.run([sys.executable, str(root/'bridge.py'), 'wait', str(root), str(root/'told-factory')], capture_output=True, text=True, timeout=60)
            assert waited.stdout.count(EVEN) == 1 and EVEN not in wake['text'], 'a wait tells the trend, which a replay cannot know: ' + waited.stdout
            assert waited.stdout.replace(EVEN, '') == wake['text'] + '\n', f'a replay tells what wait prints: {waited.stdout!r} is not {wake["text"]!r}'
            assert 'run bridge.py install' in waited.stdout.splitlines()[-1], 'a wait with no guide beside it says how to get one: ' + waited.stdout
            recorded = json.loads(next(root.glob('wf-oversee-*/wakes.jsonl')).read_text().splitlines()[-1])
            assert recorded.keys() == wake.keys() and recorded['machines']['local'].keys() == wake['machines']['local'].keys(), 'a replay keeps the format of the record'

        brief = happened('00:35', 'wake', 'question_asked', answered='00:45', question='q:brief')
        stuck = happened('00:40', 'wake', 'unit_stuck', unit=5)
        wakes = replayed([brief, stuck], '00:30', '00:59')
        assert ends(wakes) == [(at('00:35'), 'news', 20), (at('00:40'), 'news', 20)], 'a question answered since wakes first when an earlier reading holds it'
        assert [w['machines']['local']['items'] for w in wakes] == [[brief['item']], [stuck['item']]]

        assert [w[0] for w in ends(replayed([], '00:00', '08:00'))] == [at(clock) for clock in ('00:20', '01:00', '02:20', '04:10', '06:00', '07:50')], 'a quiet replay backs off as wait does'


CASES = (
    'starts_and_acts',
    'reads_the_owner_digest_beside_status',
    'waits_and_records',
    'tells_trends_and_how_a_wait_ended',
    'waits_for_no_command_it_may_not_kill',
    'reports',
    'tells_each_fault_once',
    'tells_a_slow_machine_once',
    'tells_a_slow_machine_that_is_lost',
    'clears_no_fault_it_could_not_judge',
    'tells_a_late_pull_request_once',
    'tells_faults_during_a_wait',
    'backs_off_and_tells_a_machine_that_is_down',
    'prints_a_default_wait_before_it_is_killed',
    'tells_what_a_stopped_wait_could_not_reach',
    'tells_a_moved_factory',
    'hands_over_to_another_copy',
    'says_whether_a_wait_runs',
    'oversees_runs_elsewhere_without_a_local_one',
    'attends_a_run_that_opens_later',
    'is_replaced_from_any_machine',
    'starts_a_run_on_a_named_machine',
    'stops_the_machine_named_or_all',
    'never_calls_a_machine_stopped_that_did_not_say_so',
    'stops_the_only_machine_as_before',
)
GUIDED = set()


def overseen(case):
    """Run one case with a root, factories and a server of its own, so that the cases can run side by side."""
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp).resolve()
        shutil.copy(HERE/'bridge.py', root)
        shutil.copy(GUIDE, root/'overseer.md')
        (root/'docs').mkdir()
        (root/'docs'/'overseeing-a-run.md').write_text('Project notes.\n')
        (root/'other').mkdir()
        program(root/'factory', FACTORY)
        program(root/'other'/'factory', FACTORY)
        (root/'other'/'running').touch()
        (root/'bin').mkdir()
        program(root/'bin'/'ssh', SSH)
        program(root/'bin'/'systemctl', SYSTEMCTL)
        bridge = [sys.executable, str(root/'bridge.py')]
        remote = bridge + ['remote', 'fakehost', 'other', './factory']
        settings = {'path': [str(root/'bin')], 'roots': {str(root): {'factories': {'other': {'command': remote}}}}}
        (root/'config.json').write_text(json.dumps(settings))

        p = subprocess.Popen(bridge + [str(root), str(root/'factory')], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

        def call(name, error=False, server=p, **args):
            print(json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': 'tools/call', 'params': {'name': 'overseer_'+name, 'arguments': args}}), file=server.stdin, flush=True)
            r = json.loads(server.stdout.readline())['result']
            assert bool(r.get('isError')) == error, r
            return r['content'][0]['text'] if error else json.loads(r['content'][0]['text'])

        def cursors():
            return json.loads(next(root.glob('wf-oversee-*/cursors.json')).read_text())

        def wakes(*args):
            done = subprocess.run(bridge + ['wakes', str(root), str(root/'factory'), *args], capture_output=True, text=True, timeout=60)
            assert done.returncode == 0 and not done.stderr, done
            return [json.loads(line) for line in done.stdout.splitlines()]

        def report():
            done = subprocess.run(shlex.split(scheduled['prompt'].split('\n\n')[1]), cwd='/', capture_output=True, text=True, timeout=60)
            assert done.returncode == 0 and not done.stderr, done
            return done.stdout

        def shown(at):
            return datetime.datetime.fromisoformat(at).astimezone().strftime('%m-%d %H:%M')

        def state(name):
            return next(root.glob('wf-oversee-*'))/name

        def given(mode, folder=root):
            """What the fake factory answers a waiting news call with in this mode."""
            (folder/'mode').write_text(mode)
            return json.loads(subprocess.run([str(folder/'factory'), 'news', '--json', '--wait'], cwd=folder, check=True, capture_output=True, text=True).stdout)

        def attends(folder=root):
            return (folder/'attended').read_text().strip()

        def take_actions(folder=root):
            path = folder/'actions'
            if not path.exists():
                return []
            args = path.read_bytes().decode().split('\0')[:-1]
            path.unlink()
            return args

        scheduled = {}

        def before_guide(out):
            """What a wait printed before its last line, which must name the guide."""
            assert out.endswith('\n' + guide_line(root)) and out.count('guide: ') == 1, 'every wait ends with one line that names the guide: ' + out
            last = json.loads(state('wakes.jsonl').read_text().splitlines()[-1])
            assert last['text'] + '\n' == out, 'the record holds what the wait printed'
            GUIDED.add(last['ended_by'])
            return out.removesuffix(guide_line(root))

        def wait(local, other, *extra, minutes=1, timeout=200):
            (root/'mode').write_text(local)
            (root/'other'/'mode').write_text(other)
            began = time.monotonic()
            limit = [] if minutes is None else ['--minutes', str(minutes)]
            done = subprocess.run(bridge + ['wait', str(root), str(root/'factory'), *limit, *extra], capture_output=True, text=True, timeout=timeout)
            assert done.returncode == 0, done
            return before_guide(done.stdout), time.monotonic() - began

        def wait_check(name):
            done = subprocess.run(bridge + ['waiting', str(root), str(root/'factory'), '--attended-by', name], capture_output=True, text=True, timeout=60)
            assert done.returncode == 0 and not done.stderr, done
            return done.stdout

        def until(seen, begun, happened):
            deadline = time.monotonic() + 30
            while not seen():
                assert begun.poll() is None, f'the wait ended with {begun.returncode} before {happened}'
                assert time.monotonic() < deadline, f'30 seconds passed before {happened}'
                time.sleep(.05)

        def until_it_asks(begun, asked):
            until(lambda: (root/'news-args').read_text().count('--wait') > asked, begun, 'it asked the factory for news')

        def begin_wait(name):
            for folder in (root, root/'other'):
                (folder/'mode').write_text('sleep')
            begun = subprocess.Popen(bridge + ['wait', str(root), str(root/'factory'), '--attended-by', name], stdout=subprocess.PIPE, text=True)
            until(lambda: wait_check(name).startswith('waiting:'), begun, 'bridge.py waiting said that it runs')
            return begun

        def check_backstop(handed):
            call = handed['backstop']
            assert call['tool'] == 'schedule_task' and call['arguments'].keys() == {'title', 'prompt', 'schedule', 'bindToCurrentThread', 'clientRequestId'}, call
            assert call['arguments']['schedule'] == {'type': 'interval', 'everyMs': 3600000}, 'the backstop wakes the thread every hour'
            assert call['arguments']['bindToCurrentThread'] is True, 'the backstop wakes the overseer\'s own thread'
            assert attends() in call['arguments']['title'] and attends() in call['arguments']['clientRequestId'], 'each overseer has a backstop of its own'
            lines = call['arguments']['prompt'].splitlines()
            check = shlex.join(bridge + ['waiting', str(root), str(root/'factory'), '--attended-by', attends()])
            assert lines.index(check) < lines.index(handed['wait_command']), 'the backstop looks for a wait before it starts one'
            assert [line for line in lines if line.startswith('If it prints "waiting:", do nothing')], lines
            assert [line for line in lines if line.startswith('If it prints "superseded:", do what that line says')], lines
            assert [line for line in lines if line.startswith('If it prints "not waiting:"') and 'Handle the news' in line], lines
            assert 'backstop' in handed['next'] and handed['next'].index('backstop') < handed['next'].index('wait_command'), 'the backstop comes before the first wait'
            return check

        requeue = ['tracker', 'requeue', '32']
        why = "the proxy's back; try again"
        low = {'key': 'low_disk', 'since': '2026-12-19T01:00:00Z', 'reason': 'Free space is below the floor.'}
        down = {'key': 'left_down:lane-2', 'since': '2026-12-19T01:10:00Z', 'reason': 'lane-2 was left down.'}

        def faults(*standing):
            (root/'other'/'faults').write_text(json.dumps(standing))

        def told():
            return json.loads(next(root.glob('wf-oversee-*/faults.json')).read_text())

        module = 'import sys, bridge; bridge.setup(*sys.argv[1:3])\n'

        def inside(code):
            return subprocess.run([sys.executable, '-c', module + code, str(root), str(root/'factory')], cwd=root, check=True, capture_output=True, text=True, timeout=100).stdout

        short = {'key': 'queue_short', 'since': '2026-12-19T01:20:00Z', 'reason': 'The queue holds 1 takeable unit for 3 running lanes.'}

        too_long = 'status took too long: no answer within 1 seconds'

        # Only the machine made slow gets the short limit: another that is merely busy must still answer.
        slow_after_a_second = ('bridge.STATUS_LIMIT, run = 1, bridge.run\n'
                               'def run_in_time(*args, timeout=45, **others):\n'
                               '    folder = "other" if "fakehost" in args else "third" if "thirdhost" in args else "."\n'
                               '    slow = args[-2:] == ("status", "--json") and bridge.Path(folder, "slow").exists()\n'
                               '    return run(*args, timeout=timeout if slow else 60, **others)\n'
                               'bridge.run = run_in_time\n')

        def wait_on_slow(mode):
            for folder in (root, root/'other'):
                (folder/'mode').write_text(mode)
            return before_guide(inside(slow_after_a_second + 'bridge.FAULTS_EVERY = .5; bridge.wait(1)'))

        # On macOS killpg says EPERM, not ESRCH, of a group whose processes have all ended but not been waited for.
        as_on_a_mac = ('import errno, os\n'
                       'ended, killpg = set(), os.killpg\n'
                       'def killpg_of_a_mac(group, by):\n'
                       '    if group in ended:\n'
                       '        try:\n'
                       '            if hasattr(os, "waitid"): os.waitid(os.P_PID, group, os.WEXITED | os.WNOWAIT)\n'
                       '        except ChildProcessError:\n'
                       '            pass\n'
                       '        raise PermissionError(errno.EPERM, os.strerror(errno.EPERM))\n'
                       '    ended.add(group)\n'
                       '    killpg(group, by)\n'
                       'os.killpg = killpg_of_a_mac\n')

        def begin(**args):
            started = call('start', **args)
            scheduled.update(started['daily_report']['arguments'])
            return started

        def starts_and_acts():
            assert 'not attached' in call('act', args=requeue, why=why, error=True)
            assert not take_actions(), 'attach before acting'
            (root/'other'/'running').unlink()
            error = call('take_over', error=True)
            assert 'No run is open' in error and 'nothing was started' in error, error
            assert not (root/'starts').exists()
            (root/'other'/'running').touch()

            started = begin(lanes=2, only=['ready', 'small'])
            assert take_actions() == ['up', '--lanes', '2', '--until', '8h', '--only', 'ready', '--only', 'small']
            assert (root/'starts').read_text().splitlines() == ['up --lanes 2 --until 8h --only ready --only small']
            assert started['guide'] == GUIDE.read_text() and started['project_notes'] == 'Project notes.\n'
            assert started['wait_command'].split()[-5:] == ['wait', str(root), str(root/'factory'), '--attended-by', attends()] and str(root/'bridge.py') in started['wait_command']
            assert re.fullmatch('overseer-[0-9a-f]{8}', attends()) and attends(root/'other') == attends(), 'every machine records the one name'
            assert 'not_attended' not in started
            check = check_backstop(started)
            assert subprocess.run(shlex.split(check), capture_output=True, text=True, timeout=60).stdout == wait_check(attends())
            assert wait_check(attends()).startswith('not waiting:') and 'none has ended yet' in wait_check(attends())
            assert 'wait_command' in started['next'] and 'guide' in started['next']
            assert set(started['machines']) == {'local', 'other'} and started['machines']['other']['machine'] == 'fakehost'
            assert started['machines']['other']['lanes'][0]['unit'] == 5
            assert 'retired_watch' not in started
            assert cursors() == {'local': f'{root.name}-0', 'other': 'other-0'}, 'start marks every machine\'s news at the present'

            assert started['daily_report']['tool'] == 'schedule_task'
            assert 'make the daily_report call, which updates the scheduled task of its title if there is one' in started['next'], \
                'a skipped call leaves the old task running a stale command'
            assert all(words in started['guide'] for words in ('`scheduledTaskId`', 'keep its hour')), 'without its id a second task is made'
            assert '`bridge.py outside-check`' in started['guide'], 'an installed guide has only the bridge beside it, so that says how'
            told = subprocess.run([sys.executable, root/'bridge.py', 'outside-check', root, root/'factory'], capture_output=True, text=True, timeout=60).stdout
            script = told.split('```sh\n')[1].split('```')[0]
            assert check.split()[1:-1] == re.search(r'python3 (.* --attended-by) "\$name"', script)[1].split(), 'its timer asks what the backstop asks'
            assert not re.search('ROOT|FACTORY|BRIDGE', told) and subprocess.run(['sh', '-n'], input=script, text=True, timeout=60).returncode == 0
            assert scheduled.keys() == {'title', 'prompt', 'schedule', 'bindToCurrentThread'}, 'only fields schedule_task takes'
            assert scheduled['schedule'] == {'type': 'fixed_time', 'timeOfDay': '09:00'}, 'every day at one local time'
            assert scheduled['bindToCurrentThread'] is False, 'the report needs a thread of its own: the overseer\'s never finishes'
            told = report()
            assert told.startswith('All is well.\n') and 'No wait of an overseer is on record.' in told, told
            assert f'local ({socket.gethostname()}): run 7 is open: 1 claimed\n' in told and 'other (fakehost): run 7 is open' in told, told

            assert call('start', lanes=5)['run']['id'] == 7
            assert (root/'starts').read_text().splitlines() == ['up --lanes 2 --until 8h --only ready --only small'], 'a second start attaches'

            first_name = attends()
            (root/'watch-active').touch()
            handed = call('take_over')
            unit = next(root.glob('wf-oversee-*')).name + '-7.service'
            assert handed['retired_watch'] == unit and (root/'stopped').read_text().split() == [unit]
            assert handed['guide'] == GUIDE.read_text() and handed['project_notes'] == 'Project notes.\n'
            assert handed['daily_report'] == started['daily_report'], 'a later overseer finds the scheduled task by its title'
            assert handed['wait_command'].split()[-1] == attends() != first_name, 'each start or take-over attends under a new name'
            check_backstop(handed)
            assert 'retired_watch' not in call('take_over')
            assert call('status')['machines']['other']['run']['id'] == 7

            goal_lane = dict(name='trim-tests', lane='lane-10001', label='slow', state='working', started_by='overseer-1',
                             goal=dict(text='tests under 1475 seconds', set_by='overseer-1', set_at='2026-12-23T10:00:00Z', why='slow checks'),
                             first_reading=dict(value=1912.0, at='2026-12-23T10:00:00Z', by='overseer-1'), latest_reading=None,
                             unit=9, step='work', since='2026-12-23T10:05:00Z', running=True, left_down=None)
            (root/'other'/'goal-lanes').write_text(json.dumps([goal_lane | dict(holder='lane-10001', job='job')]))
            for shows in ('status', 'take_over'):
                seen = call(shows)['machines']
                assert seen['other']['goal_lanes'] == [goal_lane], f'{shows} shows each lane for one goal, its goal and its unit'
                assert seen['local']['goal_lanes'] == [], 'a machine without one shows none'
            (root/'other'/'goal-lanes').unlink()

            for args in (['lane'], ['install'], ['tracker'], ['tracker', 'add'], ['tracker', 'recall', '32'], ['tracker requeue', '32']):
                refused = call('act', args=args, why=why, error=True)
                assert 'tracker requeue, tracker park, tracker unpark, tracker prioritize, tracker exempt, tracker unexempt, tracker answer, tracker drop, tracker note, repair-note, resize, goal-lane, up, down' in refused, refused
            for override in (['--by', 'owner'], ['--by=owner'], ['--note', 'another reason'], ['--note=other'], ['--why', 'another reason'], ['--state-dir', 'elsewhere']):
                assert override[0].split('=')[0] in call('act', args=requeue + override, why=why, error=True)
            for invalid in (dict(args='up', why=why), dict(args=['tracker', 'park', 32], why=why), dict(args=requeue),
                            dict(args=[], why=why), dict(args=requeue, why=' '), dict(args=requeue, why=why, by='owner')):
                call('act', error=True, **invalid)
            assert 'unknown' in call('act', args=requeue, why=why, machine='unknown', error=True)
            for machine, args in (('local', ['up', '--when-quiet', '2h']), ('other', ['up', '--lanes', '2', '--when-quiet=2h'])):
                refused = call('act', args=args, machine=machine, why=why, error=True)
                assert '--when-quiet' in refused and 'shell' in refused and '--by NAME --note WHY' in refused, refused
            assert not take_actions() and not take_actions(root/'other'), 'refused arguments must run nothing'

            assert call('act', args=requeue, why=why) == f'result from {root.name}'
            assert take_actions() == requeue + ['--by', attends(), '--note', why], 'use the latest name from take-over and one whole reason'
            assert not take_actions(root/'other'), 'the machine defaults to local'
            for name in ('github:octo/tools#12', 'octo/tools#12', 'issue:12'):
                assert call('act', args=['tracker', 'park', name], machine='other', why=why) == 'result from other'
                assert take_actions(root/'other') == ['tracker', 'park', name, '--by', attends(), '--note', why], 'the factory reads the name of a unit, so the bridge passes it on as it was given'
            note = ['tracker', 'note', '32', "checked 'proxy'; it responds"]
            assert call('act', args=note, machine='other', why=why) == 'result from other'
            assert take_actions(root/'other') == note + ['--by', attends(), '--note', why], 'keep each argument intact through remote and ssh'
            assert not take_actions(), 'a remote action must run only there'
            call('act', args=['tracker', 'note', '32', '--', '-v worked'], why='--quiet hid the error')
            assert take_actions() == ['tracker', 'note', '32', '--by', attends(), '--note=--quiet hid the error', '--', '-v worked']

            for args in (['start', 'trim-tests', '--label', 'slow', '--goal', 'tests under 1475 seconds'], ['goal', 'trim-tests', 'tests under 1000 seconds'],
                         ['reading', 'trim-tests', '1600.5'], ['end', 'trim-tests']):
                assert call('act', args=['goal-lane', *args], machine='other', why=why) == 'result from other'
                assert take_actions(root/'other') == ['goal-lane', *args, '--by', attends(), '--note', why], 'the acting overseer starts, changes and ends a lane for one goal'

            listed = ''.join(f'unit {unit} would be handed back\n' for unit in range(1, 51))
            (root/'other'/'in-flight').write_text(listed)
            refused = call('act', args=['up'], machine='other', why=why, error=True)
            assert listed + 'up changed nothing: units would be handed back as listed above' in refused, 'return the whole list before the refusal'
            assert take_actions(root/'other') == ['up', '--by', attends(), '--note', why]
            (root/'other'/'in-flight').unlink()

            installed = root/'installed'
            shutil.copy(HERE/'test_bridge.py', root)
            subprocess.run(bridge + ['install', str(installed)], check=True, capture_output=True)
            assert {f.name for f in installed.iterdir()} >= {'bridge.py', 'test_bridge.py', 'overseer.md'}

        def reads_the_owner_digest_beside_status():
            here, there = root/'digest', root/'other'/'digest'
            here.write_text('Needs a decision\n  Pick a format\n')
            there.write_text('Landed\n  Split the lexer\n')
            for tool in ('start', 'take_over', 'status'):
                seen = call(tool)['machines']
                assert seen['local']['owner_digest'] == here.read_text().rstrip(), seen
                assert seen['other']['owner_digest'] == there.read_text().rstrip(), seen

            quiet, _ = wait('quiet', 'quiet')
            there.unlink()
            seen = call('status')['machines']
            other = seen['other']
            assert other['run']['id'] == 7 and other['owner_digest'] is None, 'keep the status when goals fails'
            assert other['owner_digest_error'] == "error: unrecognized subcommand 'goals'", other
            assert seen['local']['owner_digest'] == here.read_text().rstrip(), seen
            assert wait('quiet', 'quiet')[0] == quiet, 'neither the digest nor its error changes what wait prints'

            os.mkfifo(there)
            other = call('status')['machines']['other']
            assert other['owner_digest'] == 'beside status', 'run goals digest and status together so the pipe can open'
            there.unlink()
            (root/'other'/'digest-hangs').touch()
            limit = 2
            began = time.monotonic()
            out = inside(f'import json; bridge.TREND_LIMIT = {limit}; print(json.dumps(bridge.call("overseer_status", {{}})))')
            assert limit <= time.monotonic() - began < limit + 3, 'give the digest the full trend limit, then stop it and its children'
            other = json.loads(out)['machines']['other']
            assert other['run']['id'] == 7 and other['owner_digest'] is None, other
            assert other['owner_digest_error'] == f'no answer within {limit} seconds', other

        def waits_and_records():
            begin()
            out, took = wait('wake', 'sleep')
            assert took < 30, f'wait returns on the first machine to wake, took {took:.0f}s'
            assert out.splitlines()[-1] == 'woke: news', out
            assert out.index('unit_stuck') < out.index('landed'), 'wake items come before the summary'
            assert 'Share a callback (unit 32)' in out and 'Tidy the parser (unit 36)' in out, out
            assert 'incident 41 · 2 units are stuck\n      - Rename the cache (unit 33): no route to host\n      - Split the lexer (unit 34) stuck again after factory requeued it at 2026-12-19T01:50:00Z: timed out' in out, out
            assert 'other (fakehost):' in out and 'cursor stays put' in out, out
            assert cursors() == {'local': f'{root.name}-woke', 'other': 'other-0'}
            assert f'--after {root.name}-0' in (root/'news-args').read_text()

            out, _ = wait('quiet', 'quiet')
            assert out.splitlines()[-1] == 'woke: time', out
            assert cursors() == {'local': f'{root.name}-quiet', 'other': 'other-quiet'}
            assert f'--after {root.name}-woke' in (root/'news-args').read_text().splitlines()[-1]

            assert out.count("  trend not read: error: unrecognized subcommand 'trend'\n") == 2 and 'Usage' not in out, 'a factory without the command gets one line: ' + out

            out, took = wait('big', 'sleep')
            assert took < 30 and out.splitlines()[-1] == 'woke: news' and 'unit 1499' in out, 'news larger than a pipe still arrives'
            assert cursors()['local'] == f'{root.name}-big'

            record = wakes()
            assert len(record) == 3 and [w['ended_by'] for w in record] == ['news', 'time', 'news'], record
            for earlier, later in zip(record, record[1:]):
                assert earlier['began'] <= earlier['ended'] <= later['began']
                for name in ('local', 'other'):
                    assert later['machines'][name]['cursor_before'] == earlier['machines'][name]['cursor_after']
            first, second, third = (w['machines'] for w in record)
            assert first['local']['cursor_before'] == f'{root.name}-0' and third['local']['cursor_after'] == cursors()['local']
            assert first['local']['items'] == given('wake')['items'] and third['local']['items'] == given('big')['items']
            stuck = first['local']['items'][1]
            assert (stuck['kind'], stuck['unit'], stuck['at']) == ('unit_stuck', 32, '2026-12-19T01:58:30.493Z')
            assert first['other'] == dict(host='fakehost', state='stopped', cursor_before='other-0', cursor_after='other-0', items=[], new_faults=[], cleared_faults=[])
            assert second['other']['state'] == 'news' and second['other']['items'] == []
            assert record[2]['text'] + '\n' == out + guide_line(root) and record[2]['overseer'] is None
            assert wakes('--since', record[1]['ended']) == record[1:] and wakes('--since', '2999-01-01') == []
            local = datetime.datetime.fromisoformat(record[2]['ended']).astimezone().replace(tzinfo=None).isoformat()
            assert wakes('--since', local) == record[2:], 'a time without an offset is local'

            kept = state('wakes.jsonl').read_bytes()
            for folder in (root, root/'other'):
                (folder/'mode').write_text('big')
            command = bridge + ['wait', str(root), str(root/'factory'), '--minutes', '1']
            with state('control.lock').open('a') as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                pair = [subprocess.Popen(command, stdout=subprocess.PIPE, text=True) for _ in range(2)]
                for waiting in pair:
                    while (line := waiting.stdout.readline()) != 'woke: news\n':
                        assert line, 'the wait ended without its last line'
                time.sleep(.5)
                assert state('wakes.jsonl').read_bytes() == kept, 'a wait records itself only under the lock'
            for waiting in pair:
                assert waiting.wait(timeout=60) == 0
                waiting.stdout.close()
            assert state('wakes.jsonl').read_bytes().startswith(kept), 'the record is only appended to'
            assert len(wakes()) == 5
            for both in wakes()[3:]:
                assert both['ended_by'] == 'news' and any(len(m['items']) == 1501 for m in both['machines'].values()), 'waits that end together are both whole'

        def tells_trends_and_how_a_wait_ended():
            begin()
            def trends(here, there):
                for folder, trend in ((root, here), (root/'other', there)):
                    (folder/'trend').write_text(trend)

            trends('FIGURE  LAST 3h\nchanges landed per hour  2.00\n', 'FIGURE  LAST 3h\nchanges landed per hour  7.00\n')
            for mode, woke in (('wake', 'news'), ('summary', 'time')):
                out, _ = wait(mode, mode)
                here, there = out.split('other (fakehost):\n')
                assert here.endswith('  trend:\n    FIGURE  LAST 3h\n    changes landed per hour  2.00\n'), f'a wake for {woke} tells each machine\'s trend after its summary: ' + out
                assert there.endswith(f'  trend:\n    FIGURE  LAST 3h\n    changes landed per hour  7.00\nwoke: {woke}\n'), out
            assert set((root/'spent-args').read_text().splitlines()) == {'spent trend'}
            seen = call('status')['machines']
            assert [seen[name]['trend'].splitlines()[-1][-4:] for name in ('local', 'other')] == ['2.00', '7.00'], seen

            (root/'other'/'hangs').touch()
            (root/'mode').write_text('wake')
            (root/'other'/'mode').write_text('sleep')
            began = time.monotonic()
            waited = subprocess.run([sys.executable, '-c', 'import sys, bridge; bridge.TREND_LIMIT = 1; bridge.setup(*sys.argv[1:]); bridge.wait(1)',
                                     str(root), str(root/'factory')], cwd=root, check=True, capture_output=True, text=True, timeout=100)
            out = before_guide(waited.stdout)
            assert time.monotonic() - began < 30, 'a trend that hangs holds up no wake past its limit'
            assert out.endswith('  trend not read: no answer within 1 seconds\nwoke: news\n') and 'changes landed per hour  2.00' in out, out
            for file in (root/'other'/'hangs', root/'trend', root/'other'/'trend'):
                file.unlink()
            assert 'unrecognized' in call('status')['machines']['other']['trend_error']

            for folder in (root, root/'other'):
                (folder/'mode').write_text('sleep')
            asked = (root/'news-args').read_text().count('--wait')
            waiting = subprocess.Popen([sys.executable, '-c', f'{module}{as_on_a_mac}bridge.wait(1)', str(root), str(root/'factory')],
                                       cwd=root, stdout=subprocess.PIPE, text=True)
            until_it_asks(waiting, asked)
            waiting.send_signal(signal.SIGTERM)
            assert waiting.communicate(timeout=60)[0] == '' and waiting.returncode == 0
            assert wakes()[-1]['ended_by'] == 'stopped' and wakes()[-1]['text'] == '', 'a wait stopped by a signal is recorded'

            good = state('cursors.json').read_text()
            state('cursors.json').write_text('not json')
            out, _ = wait('quiet', 'quiet')
            assert out.startswith('wait failed: ') and out.endswith('\nwoke: time\n'), out
            failed = wakes()[-1]
            assert failed['ended_by'] == 'failed' and failed['error'] in out, failed
            state('cursors.json').write_text(good)

            before = cursors()
            out, took = wait('wake', 'wake', '--generation', '1')
            assert out.startswith('superseded:') and attends() in out and took < 30, 'a wait command from before names is superseded: ' + out
            assert cursors() == before, 'a superseded wait moves no cursor'
            late = wakes()[-1]
            assert late['ended_by'] == 'superseded' and late['overseer'] is None, late
            assert {name: m['cursor_after'] for name, m in late['machines'].items()} == before
            assert {m['state'] for m in late['machines'].values()} == {'not_asked'}

            alive = wakes()[-2]
            told = report()
            assert f'last wait on record ended {shown(alive["ended"])}, 0h ' in told and '(by failed, as no name)' in told, \
                'a replaced overseer\'s wait must not pass for the current one\'s: ' + told
            assert told.startswith('All is well.\n') and cursors() == before and wakes()[-1] == late, 'the report changes nothing'

        def waits_for_no_command_it_may_not_kill():
            for file in (root/'other'/'hangs', root/'other'/'digest-hangs'):
                file.touch()
            began = time.monotonic()
            seen = json.loads(inside('import json, os, signal\n'
                                     'killpg, denied = os.killpg, []\n'
                                     'def deny(group, by):\n'
                                     '    denied.append(group)\n'
                                     '    raise PermissionError(1, "Operation not permitted")\n'
                                     'os.killpg, bridge.TREND_LIMIT, bridge.KILL_GRACE = deny, 1, .5\n'
                                     'try:\n'
                                     '    seen = bridge.views_with_trends()["other"]\n'
                                     'finally:\n'
                                     '    for group in denied: killpg(group, signal.SIGKILL)\n'
                                     'print(json.dumps(seen | dict(denied=len(denied))))'))
            assert time.monotonic() - began < 30, 'a command that may not be killed is not waited for'
            not_stopped = 'no answer within 1 seconds, and it could not be stopped: Operation not permitted'
            assert seen['denied'] == 2 and seen['trend_error'] == seen['owner_digest_error'] == not_stopped, seen
            assert seen['run']['id'] == 7, 'the status is told all the same: ' + str(seen)

        def reports():
            begin()
            wait('quiet', 'quiet')
            alive = wakes()[-1]
            long_ago = '2026-12-19T01:00:00Z'

            def waiting(unit, title, *on, owner=True):
                return dict(unit=unit, title=title, since=long_ago, ready=False, only_the_owner_moves=owner, on=on)

            merge = 'probe:owner-pr:12@abc waits on someone who may merge (open)'
            (root/'other'/'waiting').write_text(json.dumps([waiting(40, 'Sign the build', merge), waiting(41, 'Split the lexer', 'job:4 "tests": still going (running)', owner=False)]))
            told = report()
            assert told.startswith(f'Not well:\n  - other (fakehost): only a person can move Sign the build (unit 40), waiting since {shown(long_ago)}, '), \
                'a pull request left for someone who may merge is not well: ' + told
            assert merge in told and 'Split the lexer' not in told, told
            (root/'other'/'waiting').write_text(json.dumps([
                waiting(42, 'Ship the key', 'q:4 "Which key signs it?" is open: answer or withdraw it'),
                waiting(43, 'Call it back', 'unit 32 "Share a callback" is stuck: still red'),
                waiting(44, 'Use the cache', 'unit 32 "Share a callback" is stuck: still red', 'unit 3 "Rename the cache" is parked: later')]))
            (root/'silent-since').write_text(long_ago)
            (root/'other'/'needs').write_text(json.dumps(dict(
                questions=[dict(question='q:key', title='Which key signs it?', asked_at=long_ago, waiting=2)],
                stuck=[dict(unit=32, title='Share a callback', why='cannot: still red\nand a long log', since=long_ago)])))
            (root/'other'/'faults').write_text(json.dumps([dict(key='low_disk', since=long_ago, reason='Free space is below the floor.')]))
            told = report()
            assert told.startswith(f'Not well:\n  - local ({socket.gethostname()}): unattended since {shown(long_ago)}, '), 'a dead overseer shows: ' + told
            assert f'{attends()} was the last to attend it' in told and f'ended {shown(alive["ended"])}' in told, told
            asks, faulty, stuck = (told.index(text) for text in ('Which key signs it? (q:key)', 'fault low_disk', 'Share a callback (unit 32): cannot: still red\n'))
            assert 'Ship the key' not in told and 'Call it back' not in told, 'a listed question or stuck unit is told once: ' + told
            assert asks < told.index('Use the cache (unit 44)') < faulty and told.count('Share a callback') == 1 and '"Rename the cache" is parked: later' in told, told
            assert asks < faulty < stuck and 'long log' not in told, 'what needs the operator comes first: ' + told
            (root/'other'/'disconnected').touch()
            told = report()
            assert 'other (fakehost): cannot be reached: ssh: connection lost' in told and 'low_disk' not in told, told
            for name in ('disconnected', 'needs', 'faults', 'waiting'):
                (root/'other'/name).unlink()
            (root/'silent-since').unlink()

        def tells_each_fault_once():
            begin()
            faults(low)
            assert call('status')['machines']['other']['faults'] == [low]
            out, _ = wait('quiet', 'quiet')
            assert out.splitlines()[-1] == 'woke: news', out
            assert '  wake:\n' in out and 'fault low_disk · Free space is below the floor.' in out, out
            assert out.index('other (fakehost):') < out.index('low_disk') and told() == {'local': [], 'other': ['low_disk']}, out
            assert wakes()[-1]['ended_by'] == 'fault' and wakes()[-1]['machines']['other']['new_faults'] == [low]
            out, _ = wait('quiet', 'quiet')
            assert out.splitlines()[-1] == 'woke: time' and 'low_disk' not in out, 'a fault already told wakes nobody again: ' + out
            faults(low, down)
            out, _ = wait('quiet', 'quiet')
            assert out.splitlines()[-1] == 'woke: news' and 'left_down:lane-2' in out and 'low_disk' not in out, out

            old = attends()
            call('take_over')
            assert told() == {}, 'a take-over forgets the faults told'
            inside(f'bridge.keep(dict(overseer="{old}", ended=bridge.now(), machines=dict(other={{}})), {{"other": "late"}}, {{"other": ["low_disk"]}})')
            assert told() == {} and cursors()['other'] != 'late', 'a wait that outlives a take-over moves nothing for the new overseer'
            out, _ = wait('quiet', 'quiet', '--attended-by', attends())
            assert wakes()[-1]['overseer'] == attends() and f'--attended-by {attends()}' in (root/'other'/'news-args').read_text().splitlines()[-1]
            assert out.splitlines()[-1] == 'woke: news' and 'low_disk' in out and 'left_down:lane-2' in out, out

            (root/'other'/'faults').write_text('not json')
            out, _ = wait('quiet', 'quiet')
            assert 'standing faults not read' in out and 'cleared' not in out and out.splitlines()[-1] == 'woke: time', out
            assert told()['other'] == ['low_disk', 'left_down:lane-2'], 'an unread status clears nothing'

        def tells_a_slow_machine_once():
            begin()
            faults(low, down)
            wait('quiet', 'quiet')
            (root/'other'/'slow').touch()
            (root/'mode').write_text('quiet')
            (root/'other'/'mode').write_text('quiet')
            out = before_guide(inside(slow_after_a_second + 'bridge.wait(1)'))
            assert f'  standing faults not read: {too_long}\n' in out and out.endswith('woke: time\n'), 'one slow status is told and wakes nobody: ' + out
            assert 'unreachable' not in out and 'cleared' not in out and told()['other'] == ['low_disk', 'left_down:lane-2'], out
            out = wait_on_slow('sleep')
            assert f'fault status_slow:other · {too_long}, 2 looks in a row' in out and out.endswith('woke: news\n'), 'a second slow status in a row wakes: ' + out
            assert 'unreachable' not in out and wakes()[-1]['machines']['other']['state'] == 'stopped', 'a slow machine is not an unreachable one: ' + out
            assert told()['other'] == ['low_disk', 'left_down:lane-2', 'status_slow:other'], out
            out = wait_on_slow('late')
            assert 'fault status_slow' not in out and out.endswith('woke: time\n'), 'a status that stays slow is told once: ' + out

        def tells_a_slow_machine_that_is_lost():
            begin()
            faults(low, down)
            wait('quiet', 'quiet')
            (root/'other'/'slow').touch()
            wait_on_slow('sleep')
            (root/'mode').write_text('sleep')
            (root/'other'/'mode').write_text('drop')
            out = before_guide(inside(slow_after_a_second + 'bridge.FAULTS_EVERY = .5; bridge.wait(1)'))
            assert 'fault unreachable:other · ssh: connection lost' in out and out.endswith('woke: news\n'), 'a slow machine that is lost wakes at once: ' + out
            assert wakes()[-1]['ended_by'] == 'fault' and told()['other'] == ['low_disk', 'left_down:lane-2', 'status_slow:other', 'unreachable:other'], out
            out = inside(slow_after_a_second + 'bridge.report()')
            assert f'other (fakehost): {too_long}\n' in out and 'cannot be reached' not in out, out
            (root/'other'/'slow').unlink()
            faults(low, down)
            out, _ = wait('quiet', 'quiet')
            assert '  summary:\n  - fault status_slow:other · cleared' in out and out.endswith('woke: time\n'), out

        def clears_no_fault_it_could_not_judge():
            begin()
            faults(low, down)
            wait('quiet', 'quiet')
            faults(low, down, short)
            out, _ = wait('quiet', 'quiet')
            assert 'fault queue_short' in out and out.endswith('woke: news\n'), out
            unread = [dict(part='github', why='GitHub gave no answer within 5s', shown_from=None, age_seconds=None, instead='its issues are left out'),
                      dict(part='disk', why='the disk gave no answer within 1s', shown_from=None, age_seconds=None, instead='free space is left out')]
            partial = dict(not_read=unread, faults_not_judged=['low_disk', 'queue_short'])
            (root/'other'/'partial').write_text(json.dumps(partial)[1:-1])
            faults()
            out, _ = wait('quiet', 'quiet')
            assert 'fault left_down:lane-2 · cleared' in out and out.count('cleared') == 1, 'a fault whose evidence was not read does not clear: ' + out
            assert out.endswith('woke: time\n') and told()['other'] == ['low_disk', 'queue_short'], out
            assert '  not read: GitHub gave no answer within 5s; its issues are left out\n  not read: the disk gave no answer within 1s; free space is left out\n' in out, out
            assert 'may still stand, since what shows it was not read: low_disk, queue_short\n' in out, out
            seen = call('status')['machines']
            assert seen['other'].items() >= partial.items() and seen['local']['not_read'] == [], seen
            out = report()
            assert 'All is well' not in out and out.startswith('Nothing read is wrong, but not everything was read.\nNot read, '), out
            assert '\n  - other (fakehost): GitHub gave no answer within 5s; its issues are left out\n' in out, out
            (root/'other'/'partial').unlink()
            faults(low, short)
            out, _ = wait('quiet', 'quiet')
            assert 'queue_short' not in out and 'low_disk' not in out and out.endswith('woke: time\n'), 'a fault that stood through a partial status wakes nobody again: ' + out

        def tells_a_late_pull_request_once():
            begin()
            faults(low, short)
            wait('quiet', 'quiet')
            def late(number):
                return dict(key=f'finished_not_landing:{number}', since='2026-12-19T01:30:00Z', reason=f'#{number} has not landed.')

            def not_over(*keys):
                (root/'other'/'partial').write_text(json.dumps(dict(faults_not_over=keys))[1:-1])

            faults(low, short, late(7))
            out, _ = wait('quiet', 'quiet')
            assert 'fault finished_not_landing:7' in out and out.endswith('woke: news\n'), out
            faults(low, short)
            not_over('finished_not_landing:7')
            out, _ = wait('quiet', 'quiet')
            assert 'finished_not_landing' not in out and out.endswith('woke: time\n'), 'a late pull request a lane took back has not cleared: ' + out
            assert call('status')['machines']['other']['faults_not_over'] == ['finished_not_landing:7']
            not_over()
            faults(low, short, late(7))
            out, _ = wait('quiet', 'quiet')
            assert 'finished_not_landing' not in out and out.endswith('woke: time\n'), 'it wakes nobody when it waits again: ' + out
            faults(low, short, late(7), late(8))
            out, _ = wait('quiet', 'quiet')
            assert 'fault finished_not_landing:8' in out and 'landing:7' not in out and out.endswith('woke: news\n'), 'a second late one wakes: ' + out
            (root/'other'/'partial').unlink()

            faults()
            out, _ = wait('quiet', 'quiet')
            assert out.splitlines()[-1] == 'woke: time' and '  summary:\n  - fault low_disk · cleared' in out, out
            out, _ = wait('quiet', 'quiet')
            assert 'low_disk' not in out and out.splitlines()[-1] == 'woke: time', 'a cleared fault is told once: ' + out

        def tells_faults_during_a_wait():
            begin()
            faults(low)
            for mode in (root/'mode', root/'other'/'mode'):
                mode.write_text('sleep')
            began = time.monotonic()
            out = before_guide(inside('bridge.FAULTS_EVERY = 1; bridge.wait(1)'))
            assert time.monotonic() - began < 30 and 'low_disk' in out and out.splitlines()[-1] == 'woke: news', 'a fault ends a wait that has no news: ' + out

            (root/'other'/'mode').write_text('disconnect')
            before = cursors()
            began = time.monotonic()
            out = before_guide(inside('bridge.FAULTS_EVERY = .5; bridge.wait(240)'))
            assert time.monotonic() - began < 30 and 'fault unreachable:other · ssh: connection lost' in out, out
            assert wakes()[-1]['ended_by'] == 'fault' and told()['other'] == ['low_disk', 'unreachable:other'], out
            (root/'other'/'disconnected').unlink()
            faults()
            out, _ = wait('sleep', 'refuse', '--attended-by', attends(), timeout=30)
            assert 'fault unreachable:other · cleared' in out and 'fault news_error:other:' in out, out
            assert f'nobody attends run 8 yet, run attend {attends()} first' in out and out.endswith('woke: news\n'), out
            assert 'fault low_disk · cleared' in out and cursors() == before, 'a refusal still allows status but cannot move a cursor'
            out, _ = wait('summary', 'refuse', '--attended-by', attends())
            assert 'nobody attends' not in out and 'cleared' not in out and out.endswith('woke: time\n'), out
            out, _ = wait('summary', 'summary')
            assert re.search(r'fault news_error:other:\w+ · cleared', out) and told()['other'] == [], out
            out, _ = wait('summary', 'unreadable', '--attended-by', attends())
            assert 'fault news_error:other:' in out and 'cannot read stored news' in out and out.endswith('woke: news\n'), out
            out, _ = wait('summary', 'unreadable', '--attended-by', attends())
            assert 'news_error' not in out and out.endswith('woke: time\n'), 'ignore changing attendance logs for the same news error: ' + out
            faults(low)
            wait('summary', 'summary')

        def backs_off_and_tells_a_machine_that_is_down():
            begin()
            faults(low)
            wait('summary', 'summary')
            for override, expected in [(None, 20), (None, 40), (7, 7), (None, 110)]:
                out, _ = wait('summary', 'summary', minutes=override)
                assert 'landed' in out and out.endswith('woke: time\n'), out
                assert wakes()[-1]['minutes'] == expected, 'use each time wake, even with summaries, and honor --minutes'
                for folder in (root, root/'other'):
                    assert f'--wait {expected}m' in (folder/'news-args').read_text().splitlines()[-1]
            wait('wake', 'sleep', minutes=None)
            wait('summary', 'summary', minutes=None)
            assert wakes()[-1]['minutes'] == 20, 'a wake item resets the next wait to 20 minutes'

            settings['roots'][str(root)]['factories']['far'] = {'command': bridge + ['remote', 'downhost', 'other', './factory']}
            (root/'config.json').write_text(json.dumps(settings))
            out, _ = wait('sleep', 'sleep', timeout=30)
            assert 'far (downhost):' in out and 'fault unreachable:far · ssh: connect to host downhost' in out and out.endswith('woke: news\n'), out
            assert 'far' not in cursors()
            far = wakes()[-1]['machines']['far']
            assert far['state'] == 'unreachable' and 'No route to host' in far['error'] and far['cursor_before'] is far['cursor_after'] is None, far
            assert far['new_faults'][0]['key'] == 'unreachable:far' and told()['far'] == ['unreachable:far']
            out, _ = wait('summary', 'summary')
            assert 'unreachable' not in out and 'No route to host' not in out and out.endswith('woke: time\n'), out
            assert out.endswith('far (downhost):\n  nothing new\n  trend not read: its factory did not answer\nwoke: time\n'), 'a machine that stays down never reads as a quiet one: ' + out

            taken = call('take_over')
            assert set(taken['not_attended']) == {'far'} and 'No route to host' in taken['not_attended']['far'], taken
            del settings['roots'][str(root)]['factories']['far']
            (root/'config.json').write_text(json.dumps(settings))
            faults()

        def prints_a_default_wait_before_it_is_killed():
            begin()
            (root/'mode').write_text('sleep')
            (root/'other'/'mode').write_text('quiet')
            (root/'other'/'slow').touch()
            state('faults.json').write_text(json.dumps(dict(local=['unreachable:local', 'status_slow:local'], other=['status_slow:other'])))
            began = time.monotonic()
            out = before_guide(inside('\n'
                         'for limit in ("MINUTE", "NEWS_GRACE", "STATUS_LIMIT", "TREND_LIMIT", "FAULTS_EVERY"):\n'
                         '    setattr(bridge, limit, getattr(bridge, limit) / 100)\n'
                         f'bridge.wait(overseer="{attends()}")'))
            minutes = (time.monotonic() - began) * 100 / 60
            assert wakes()[-1]['machines']['local']['error'] == 'No answer before the deadline.' and minutes > 20, out
            assert 'other (fakehost):\n  nothing new\n  standing faults not read: status took too long' in out and out.endswith('woke: time\n'), out
            assert minutes < 30, f'Claude Code kills a background command after 30 minutes, and a default wait took {minutes:.0f}: shorten WAIT_MINUTES'

        def tells_what_a_stopped_wait_could_not_reach():
            begin()
            settings['roots'][str(root)]['factories']['far'] = {'command': bridge + ['remote', 'downhost', 'other', './factory']}
            (root/'config.json').write_text(json.dumps(settings))
            (root/'mode').write_text('sleep')
            (root/'other'/'mode').write_text('disconnect')
            known = dict(other=['unreachable:other'], far=['unreachable:far'])
            state('faults.json').write_text(json.dumps(known))
            out = before_guide(inside('\n' + as_on_a_mac +
                         'import signal\n'
                         'judge, lost = bridge.machine_fault_news, set()\n'
                         'def stop_once_both_are_lost(name, told, outcome, view, *slow):\n'
                         '    if outcome[0] == "unreachable" or view.get("unreachable"):\n'
                         '        lost.add(name)\n'
                         '    if lost == {"other", "far"}:\n'
                         '        os.kill(os.getpid(), signal.SIGTERM)\n'
                         '    return judge(name, told, outcome, view, *slow)\n'
                         'bridge.machine_fault_news = stop_once_both_are_lost\n'
                         'bridge.FAULTS_EVERY = .5\n'
                         'bridge.wait(1)'))
            assert out.startswith('stopped by a signal. It could not reach:\n') and 'local' not in out, out
            assert '  far (downhost): ssh: connect to host downhost: No route to host\n' in out, 'a machine whose news failed is told: ' + out
            assert '  other (fakehost): ssh: connection lost\n' in out, 'a machine lost during the wait is told: ' + out
            assert wakes()[-1]['ended_by'] == 'stopped' and told() == known, 'a stopped wait leaves its faults for the next one to tell'

        def tells_a_moved_factory():
            begin()
            (root/'faults').write_text(json.dumps([low]))
            wait('summary', 'summary')
            before = cursors()
            (root/'config.json').write_text('{}')
            (root/'factory').unlink()
            out, _ = wait('quiet', 'quiet', minutes=None, timeout=30)
            assert out.endswith('woke: news\n') and 'fault unreachable:local' in out, out
            assert str(root/'factory') in out and 'has moved' in out and 'register the bridge again with the new path' in out.lower(), out
            assert wakes()[-1]['ended_by'] == 'fault' and cursors() == before
            assert told()['local'] == ['low_disk', 'unreachable:local'] and 'cleared' not in out, 'a missing binary cannot clear a factory fault'
            out = before_guide(inside('from unittest.mock import patch\n'
                         'with patch("time.sleep") as sleep: bridge.wait()\n'
                         'sleep.assert_called_once()\n'
                         'assert 1100 < sleep.call_args.args[0] <= 1200, "a new fault resets the limit to 20 minutes"'))
            assert out.endswith('woke: time\n') and 'unreachable' not in out and 'has moved' not in out, 'wait out the limit when the only machine is still down: ' + out
            program(root/'factory', FACTORY)
            (root/'config.json').write_text(json.dumps(settings))
            out, _ = wait('summary', 'summary', minutes=None)
            assert '  summary:\n' in out and 'fault unreachable:local · cleared' in out and 'low_disk' not in out and out.endswith('woke: time\n'), out
            assert wakes()[-1]['machines']['local']['cleared_faults'] == ['unreachable:local'] and told()['local'] == ['low_disk']
            out, _ = wait('summary', 'summary', minutes=None)
            assert 'unreachable' not in out and wakes()[-1]['minutes'] == 80, 'a clearance is a one-time summary and keeps the backoff'
            (root/'faults').unlink()

            (root/'mode').write_text('move')
            (root/'other'/'mode').write_text('sleep')
            began = time.monotonic()
            out = before_guide(inside('bridge.FAULTS_EVERY = .5; bridge.wait(240)'))
            assert time.monotonic() - began < 30 and 'fault unreachable:local' in out, out
            assert str(root/'factory') in out and 'has moved' in out and 'register the bridge again with the new path' in out.lower(), 'give the fix on the first status failure during a wait: ' + out
            (root/'moved').rename(root/'factory')
            wait('summary', 'summary')

        def hands_over_to_another_copy():
            taken = begin()
            take_actions()
            name, before = attends(), cursors()
            (root/'other'/'attended').write_text('overseer-elsewhere')
            assert 'other' in call('act', args=requeue, why=why, machine='other', error=True)
            assert not take_actions(root/'other'), 'do not act on a machine attended by someone else'
            out, _ = wait('quiet', 'quiet', '--attended-by', name)
            assert out.splitlines()[-1] == 'woke: time' and 'overseer-elsewhere attends its run' in out and f'./factory attend {name}' in out, out
            assert cursors() == before | {'local': f'{root.name}-quiet'} and wakes()[-1]['machines']['other']['state'] == 'superseded', 'only the local factory says who is current'
            (root/'other'/'attended').write_text(name)

            copy = root/'copy'
            copy.mkdir()
            for file in ('bridge.py', 'overseer.md', 'config.json'):
                shutil.copy(root/file, copy)
            second = subprocess.Popen([sys.executable, str(copy/'bridge.py'), str(root), str(root/'factory')], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            blocked = None
            try:
                before = cursors()
                for folder in (root, root/'other'):
                    (folder/'mode').write_text('sleep')
                asked = (root/'news-args').read_text().count('--wait')
                blocked = subprocess.Popen(taken['wait_command'].split(), stdout=subprocess.PIPE, text=True)
                until_it_asks(blocked, asked)
                call('take_over', server=second)
                assert attends() != name
                out = blocked.communicate(timeout=30)[0]
                assert out.startswith(f'superseded: another thread, {attends()}, has taken over') and blocked.returncode == 0, 'a take-over through another copy of the bridge ends a wait in progress: ' + out
                out, took = wait('wake', 'wake', '--attended-by', name)
                assert out.startswith('superseded:') and attends() in out and took < 30, out
                assert cursors() == before, 'a wait superseded through another copy moves no cursor'
                assert [w['ended_by'] for w in wakes()[-2:]] == ['superseded'] * 2
                for machine in ('local', 'other'):
                    refused = call('act', args=requeue, why=why, machine=machine, error=True)
                    assert refused + '\n' == out, refused
                assert not take_actions() and not take_actions(root/'other'), 'a superseded server acts nowhere'
                refused = call('stop', error=True)
                assert refused + '\n' == out and not (root/'downs').exists() and (root/'running').exists(), 'a superseded server stops nothing: ' + refused
            finally:
                if blocked and blocked.poll() is None:
                    blocked.terminate()
                    blocked.wait(timeout=30)
                second.stdin.close()
                second.wait()

        def says_whether_a_wait_runs():
            begin()
            call('take_over')
            old = attends()
            missed, _ = wait('wake', 'sleep', '--attended-by', old)
            lost = wait_check(old)
            assert lost.startswith('not waiting:') and lost.endswith(':\n' + missed + guide_line(root)), 'news whose turn failed is told again: ' + lost
            killed = begin_wait(old)
            killed.kill()
            killed.communicate(timeout=30)
            assert wait_check(old).startswith('not waiting:'), 'a killed wait does not count as running'

            older = begin_wait(old)
            try:
                older.send_signal(signal.SIGSTOP)
                call('take_over')
                assert attends() != old and older.poll() is None
                assert wait_check(attends()).startswith('not waiting:'), 'a wait of an older overseer does not count for the current one'
                replaced = wait_check(old)
                assert replaced.startswith(f'superseded: another thread, {attends()}, has taken over') and 'delete the backstop' in replaced, replaced
                current = begin_wait(attends())
                assert older.poll() is None and wait_check(attends()).startswith('waiting:')
                current.terminate()
                current.communicate(timeout=30)
                assert wait_check(attends()).startswith('not waiting:')
            finally:
                older.send_signal(signal.SIGCONT)
                assert older.communicate(timeout=30)[0].startswith('superseded:')

            fresh = subprocess.Popen(bridge + [str(root), str(root/'factory')], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            try:
                stopped = call('stop', server=fresh, machine='local')
            finally:
                fresh.stdin.close()
                fresh.wait()
            assert (root/'downs').read_text().split() == ['down'] and stopped['run'] is None
            assert f'local ({socket.gethostname()}): no run is open\n' in report()

        def with_a_third():
            """A machine listed last, beside the local one and the other, that has no run yet."""
            third = root/'third'
            third.mkdir()
            program(third/'factory', FACTORY)
            (third/'mode').write_text('sleep')
            settings['roots'][str(root)]['factories']['third'] = {'command': bridge + ['remote', 'thirdhost', 'third', './factory']}
            (root/'config.json').write_text(json.dumps(settings))
            return third

        def oversees_runs_elsewhere_without_a_local_one():
            third = with_a_third()
            (root/'attended').write_text('overseer-earlier')
            taken = call('take_over')
            assert taken['overseen'] == ['other'] and taken['no_open_run'] == ['local', 'third'] and 'not_attended' not in taken, taken
            assert taken['run']['id'] == 7 and not any((folder/'starts').exists() for folder in (root, root/'other', third)), 'a take-over starts nothing'
            name = attends(root/'other')
            assert name in taken['wait_command'] and attends() == 'overseer-earlier', 'a machine without a run is not attended'

            out, took = wait('sleep', 'wake', '--attended-by', name)
            assert took < 30 and out.endswith('woke: news\n') and 'Share a callback (unit 32)' in out, 'news from the other machine wakes: ' + out
            assert 'superseded' not in out and 'overseer-earlier' not in out, 'the last run here names an earlier overseer, who replaces nobody: ' + out
            assert wakes()[-1]['machines']['local']['state'] == 'stopped', wakes()[-1]
            out, _ = wait('wake', 'sleep', '--attended-by', name)
            assert out.endswith('woke: news\n') and cursors()['local'] == f'{root.name}-woke', 'news of a machine whose run ended is still read: ' + out
            assert wait_check(name).startswith('not waiting:')

            assert call('act', args=requeue, why=why, machine='other') == 'result from other'
            take_actions(root/'other')
            refused = call('act', args=requeue, why=why, error=True)
            assert "No run is open on 'local'" in refused and 'overseer_start' in refused and not take_actions(), refused

        def attends_a_run_that_opens_later():
            third = with_a_third()
            call('take_over')
            name = attends(root/'other')
            (third/'running').touch()
            out, _ = wait('sleep', 'wake', '--attended-by', name)
            assert attends(third) == name and 'third (thirdhost):\n  its run opened and this overseer attends it now\n' in out, 'a run opened between two waits is attended: ' + out
            assert 'news_error' not in out and wakes()[-1]['machines']['third']['new_faults'] == [], out

            for folder in (root, root/'other', third):
                (folder/'mode').write_text('sleep')
            out = before_guide(inside('import threading\n'
                         'bridge.FAULTS_EVERY = .5\n'
                         'threading.Timer(1, lambda: open("running", "w").close()).start()\n'
                         'def wake():\n'
                         '    import pathlib, time\n'
                         '    while not pathlib.Path("attended").exists(): time.sleep(.05)\n'
                         '    pathlib.Path("other/faults").write_text(\'[{"key":"low_disk","reason":"low"}]\')\n'
                         'threading.Thread(target=wake, daemon=True).start()\n'
                         f'bridge.wait(1, "{name}")'))
            assert attends() == name and 'its run opened and this overseer attends it now' in out and out.endswith('woke: news\n'), 'a run opened during a wait is attended: ' + out

            (third/'attended').unlink()
            (root/'attended').unlink()
            (root/'running').unlink()
            (root/'other'/'slow').touch()
            out = before_guide(inside(f'{slow_after_a_second}bridge.wait(1, "{name}")'))
            assert not (third/'attended').exists() and 'a machine that may name a later overseer could not be read' in out, 'who is current must be known before attending: ' + out

        def is_replaced_from_any_machine():
            third = with_a_third()
            (third/'running').touch()
            taken = call('take_over')
            name = attends(third)
            assert taken['overseen'] == ['other', 'third'] and attends(root/'other') == name
            before = cursors()
            blocked = begin_wait(name)
            (third/'attended').write_text('overseer-later')
            out = blocked.communicate(timeout=30)[0]
            assert out.startswith('superseded: another thread, overseer-later, has taken over'), 'a take-over of the machine listed last ends the wait: ' + out
            assert cursors() == before and wait_check(name).startswith('superseded:')
            for refused in (call('act', args=requeue, why=why, machine='other', error=True), call('stop', error=True)):
                assert refused.startswith('superseded:') and 'overseer-later' in refused, refused
            assert not take_actions(root/'other')

            (root/'other'/'attended-at').write_text('2026-12-19T02:00:00Z')
            (third/'attended-at').write_text('2026-12-19T01:00:00Z')
            assert wait_check(name).startswith('not waiting:'), 'an overseer who attended earlier, on a machine the take-over missed, replaces nobody'
            assert wait_check('overseer-later').startswith(f'superseded: another thread, {name},'), 'of the two only the earlier one is replaced'
            (third/'attended-at').write_text('2026-12-19T03:00:00Z')
            assert wait_check(name).startswith('superseded:')
            (root/'slow').touch()
            assert inside(f'{slow_after_a_second}print(bridge.superseded_now("{name}"))') == 'None\n', 'a slow local machine may have a run that names this overseer'

        def starts_a_run_on_a_named_machine():
            third = with_a_third()
            (root/'other'/'running').unlink()
            settings['roots'][str(root)]['factories']['far'] = {'command': bridge + ['remote', 'downhost', 'other', './factory']}
            (root/'config.json').write_text(json.dumps(settings))
            error = call('take_over', error=True)
            assert all(asked in error for asked in (f'local ({socket.gethostname()}) has no run', 'other (fakehost) has no run', 'third (thirdhost) has no run',
                                                    'far (downhost) could not be asked: ssh: connect to host downhost')), 'every machine asked is named: ' + error
            assert 'local, other, third, far' in call('start', machine='unknown', error=True)

            started = begin(machine='third', lanes=3, only=['ready'])
            assert (third/'starts').read_text() == 'up --lanes 3 --until 8h --only ready\n'
            assert not any((folder/name).exists() for folder in (root, root/'other') for name in ('starts', 'running')), 'the run opens there and none here'
            assert started['overseen'] == ['third'] and started['no_open_run'] == ['local', 'other'] and set(started['not_attended']) == {'far'}, started
            assert attends(third) in started['wait_command'] and started['run']['id'] == 7

        def lines(stopped):
            return dict(line.split(' ', 1) for line in stopped['answer'])

        def drains(folder, minutes_ago=1):
            """Have down leave the run of this machine draining, as it does while a unit is in flight."""
            until = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(minutes=minutes_ago)
            (folder/'drains').write_text(until.isoformat())
            (folder/'at-down').write_text(json.dumps(dict(in_flight=[dict(unit=5, title='Tidy the parser', at_down='left_waiting', on=[])])))
            return (until + datetime.timedelta(minutes=20)).isoformat()

        def stops_the_machine_named_or_all():
            begin()
            take_actions()
            listed = call('stop')
            assert not (root/'downs').exists() and not (root/'other'/'downs').exists(), 'with two runs open and none named, neither is stopped'
            assert lines(listed) == {'local': f'({socket.gethostname()}): still running: it was not asked to stop.',
                                     'other': '(fakehost): still running: it was not asked to stop.'}, listed['answer']
            assert 'local, other' in listed['next'] and 'ask them which' in listed['next'], listed['next']
            assert 'local, other' in call('stop', machine='unknown', error=True)

            ends = drains(root/'other')
            named = call('stop', machine='other', why=why)
            assert take_actions(root/'other') == ['down', '--by', attends(), '--note', why, '--json'] and not take_actions()
            assert lines(named)['other'] == f'(fakehost): ending at {shown(ends)}; still in flight: Tidy the parser (unit 5).', named['answer']
            assert 'still running' in lines(named)['local'], 'the machine that was not named is said to run on'

            (root/'other'/'until').unlink()
            both = call('stop', machine='all', why='--the night is over')
            for folder in (root, root/'other'):
                assert take_actions(folder) == ['down', '--by', attends(root/'other'), '--note=--the night is over', '--json'], folder
            assert 'stopped' in lines(both)['local'] and 'ending at' in lines(both)['other'], both['answer']

            again = call('stop', machine='all')
            assert take_actions(root/'other') == ['down', '--by', attends(), '--note', 'the operator asked to stop the factory', '--json', '--dry-run'], \
                'a run that already ends is only asked what is in flight'
            assert not take_actions() and lines(again) == lines(both), again['answer']
            (root/'other'/'at-down').write_text('{"in_flight":[],"in_flight_unread":"the state is busy"}')
            assert 'could not be read: the state is busy' in lines(call('stop'))['other'], 'an unread list is not an empty one'

            (root/'other'/'until').unlink()
            (root/'other'/'drains').unlink()
            only = call('stop')
            assert 'stopped' in lines(only)['other'] and (root/'other'/'downs').read_text().split() == ['down'] * 3, 'the only open run needs no name'

        def never_calls_a_machine_stopped_that_did_not_say_so():
            third = with_a_third()
            (third/'running').touch()
            settings['roots'][str(root)]['factories']['far'] = {'command': bridge + ['remote', 'downhost', 'other', './factory']}
            (root/'config.json').write_text(json.dumps(settings))
            begin()
            (root/'down-fails').touch()
            drains(root/'other')
            (root/'other'/'lost-after-down').touch()
            said = lines(call('stop', machine='all'))
            assert (third/'downs').exists() and said['third'] == '(thirdhost): stopped: no run is open.', 'the machines that answer are stopped all the same'
            assert said['local'].endswith('still running: down failed: error: the state cannot be written'), said
            assert said['far'].startswith('(downhost): not reached: ssh: connect to host downhost') and 'may still be going' in said['far'], said
            assert (root/'other'/'downs').exists() and said['other'].startswith('(fakehost): not reached: ssh: connection lost'), said
            assert 'took the down, but has not been seen to end' in said['other'], 'a down it took is no proof that it stopped: ' + said['other']

        def stops_the_only_machine_as_before():
            settings['roots'] = {}
            (root/'config.json').write_text(json.dumps(settings))
            begin()
            (root/'down-fails').touch()
            assert 'the state cannot be written' in call('stop', error=True), 'a down that failed is an error'
            (root/'down-fails').unlink()
            stopped = call('stop')
            assert stopped['run'] is None and stopped['machines'].keys() == {'local'} and (root/'downs').read_text().split() == ['down']
            assert 'stopped' in lines(call('stop'))['local'] and (root/'downs').read_text().split() == ['down'], 'with no run open there is nothing to stop'

        cases = {found.__name__: found for found in (
            starts_and_acts, reads_the_owner_digest_beside_status, waits_and_records, tells_trends_and_how_a_wait_ended,
            waits_for_no_command_it_may_not_kill, reports, tells_each_fault_once, tells_a_slow_machine_once, tells_a_slow_machine_that_is_lost,
            clears_no_fault_it_could_not_judge, tells_a_late_pull_request_once, tells_faults_during_a_wait,
            backs_off_and_tells_a_machine_that_is_down, prints_a_default_wait_before_it_is_killed,
            tells_what_a_stopped_wait_could_not_reach, tells_a_moved_factory, hands_over_to_another_copy,
            says_whether_a_wait_runs, oversees_runs_elsewhere_without_a_local_one, attends_a_run_that_opens_later,
            is_replaced_from_any_machine, starts_a_run_on_a_named_machine, stops_the_machine_named_or_all,
            never_calls_a_machine_stopped_that_did_not_say_so, stops_the_only_machine_as_before)}
        assert cases.keys() == set(CASES), 'every case written here is named in CASES, or it would not run'
        try:
            cases[case]()
        finally:
            p.stdin.close()
            p.wait()


with ThreadPoolExecutor(len(CASES) + 1) as side_by_side:
    running = {'replays': side_by_side.submit(replays)} | {case: side_by_side.submit(overseen, case) for case in CASES}
failed = [case for case, ended in running.items() if ended.exception()]
for case in failed:
    print(f'test_bridge: {case} failed', file=sys.stderr)
    traceback.print_exception(running[case].exception())
if failed:
    sys.exit(f'test_bridge: failed: {", ".join(failed)}')
assert GUIDED == {'news', 'fault', 'time', 'failed', 'superseded', 'stopped'}, f'the guide\'s line must be seen after each way a wait ends, not only {GUIDED}'
print('test_bridge: all passed')
