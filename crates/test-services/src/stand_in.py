import marshal
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(sys.argv[0]))
UNITS = os.path.join(HERE, "units")
STARTED = os.path.join(HERE, "started")
SUFFIX = ".service"
ASK_FOR_THE_REAL_ONE = "a test that needs this asks for the real systemd by name (World::on_real_systemd)"
NOT_SET = "[not set]"
UNIT_FILE = ".unit"
LOOKS_AGAIN_AFTER = 1.0

CLD_EXITED, CLD_KILLED, CLD_DUMPED = 1, 2, 3
EXIT_CHDIR, EXIT_EXEC, EXIT_STDOUT = 200, 203, 209
PR_SET_CHILD_SUBREAPER = 36

TAKEN_BUT_NOT_KEPT = {"CPUWeight", "MemoryMax", "MemorySwapMax", "WatchdogSignal"}


class Refused(Exception):
    def __init__(self, why, code=1):
        super().__init__(why)
        self.code = code


class Locked:
    def __enter__(self):
        import fcntl

        self.file = os.open(os.path.join(UNITS, ".lock"), os.O_RDWR | os.O_CREAT, 0o600)
        fcntl.flock(self.file, fcntl.LOCK_EX)

    def __exit__(self, *_):
        os.close(self.file)


def path_of(name):
    return os.path.join(UNITS, name + UNIT_FILE)


def read(name):
    try:
        with open(path_of(name), "rb") as file:
            return marshal.load(file)
    except FileNotFoundError:
        return None


def write(name, unit):
    partial = f"{path_of(name)}.{os.getpid()}.partial"
    with open(partial, "wb") as file:
        marshal.dump(unit, file)
    os.replace(partial, path_of(name))


def loaded():
    try:
        entries = os.listdir(UNITS)
    except FileNotFoundError:
        return []
    names = sorted(entry.removesuffix(UNIT_FILE) for entry in entries if entry.endswith(UNIT_FILE))
    units = ((name, read(name)) for name in names)
    return [(name, unit) for name, unit in units if unit is not None]


def lives(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def text_of(path):
    try:
        with open(path) as file:
            return file.read()
    except (FileNotFoundError, ProcessLookupError):
        return ""


def processes_below(minder):
    others = {unit["minder"] for _, unit in loaded()} - {minder}
    found, left = [], [minder]
    while left:
        tasks = f"/proc/{left.pop()}/task"
        try:
            threads = os.listdir(tasks)
        except (FileNotFoundError, ProcessLookupError):
            continue
        for thread in threads:
            for child in map(int, text_of(f"{tasks}/{thread}/children").split()):
                if child in others:
                    continue
                left.append(child)
                state = text_of(f"/proc/{child}/stat").rpartition(")")[2].split()
                if state and state[0] not in "ZX":
                    found.append(child)
    return found


def memory_of(processes):
    pages = (text_of(f"/proc/{pid}/statm").split() for pid in processes)
    return sum(int(page[1]) for page in pages if page) * os.sysconf("SC_PAGE_SIZE")


class Job:
    def __init__(self, args):
        if "--" not in args:
            raise Refused(f"the stand-in for systemd-run found no command after -- in {args}")
        at = args.index("--")
        self.command = args[at + 1 :]
        self.name = self.dir = self.output = self.time_limit = None
        self.stop_timeout = 90.0
        self.oom_score_adjust = None
        self.environment = []
        words = iter(args[:at])
        for word in words:
            if word in ("--user", "--quiet", "--expand-environment=no"):
                continue
            if word == "--unit":
                self.name = next(words)
            elif word.startswith("--working-directory="):
                self.dir = word.partition("=")[2]
            elif word == "-E":
                self.environment.append(next(words))
            elif word == "-p":
                self.keeps(*next(words).split("=", 1))
            else:
                raise Refused(
                    f"the stand-in for systemd-run does not know {word}: {ASK_FOR_THE_REAL_ONE}"
                )

    def keeps(self, key, value):
        if key in ("StandardOutput", "StandardError") and value.startswith("append:"):
            self.output = value.partition(":")[2]
        elif key == "TimeoutStopSec":
            self.stop_timeout = seconds(value)
        elif key == "RuntimeMaxSec":
            self.time_limit = seconds(value)
        elif key == "OOMScoreAdjust":
            self.oom_score_adjust = value
        elif (key, value) != ("RemainAfterExit", "yes") and key not in TAKEN_BUT_NOT_KEPT:
            raise Refused(
                f"the stand-in for systemd-run cannot keep {key}={value}: {ASK_FOR_THE_REAL_ONE}"
            )

    def program(self):
        named = self.command[0]
        candidates = (
            [named]
            if "/" in named
            else [os.path.join(at, named) for at in os.environ.get("PATH", "").split(":") if at]
        )
        why = "No such file or directory"
        for candidate in candidates:
            if os.path.isfile(candidate):
                if os.access(candidate, os.X_OK):
                    return candidate
                why = "Permission denied"
        raise Refused(f"Failed to find executable {named}: {why}")

    def becomes(self, program, environment, starter_ended):
        import signal

        code = EXIT_STDOUT
        try:
            os.read(starter_ended, 1)
            os.setsid()
            os.umask(0o022)
            os.dup2(os.open("/dev/null", os.O_RDONLY), 0)
            output = os.open(self.output, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o666)
            os.dup2(output, 1)
            os.dup2(output, 2)
            if self.oom_score_adjust is not None:
                with open("/proc/self/oom_score_adj", "w") as file:
                    file.write(self.oom_score_adjust)
            code = EXIT_CHDIR
            os.chdir(self.dir)
            code = EXIT_EXEC
            signal.signal(signal.SIGXFSZ, signal.SIG_DFL)
            signal.pthread_sigmask(signal.SIG_SETMASK, [])
            os.execve(program, [program, *self.command[1:]], environment)
        finally:
            os._exit(code)


def seconds(value):
    if not value.endswith("ms"):
        raise Refused(f"the stand-in for systemd-run reads a time in ms only, not {value}")
    return int(value[:-2]) / 1000


def start(manager, args):
    job = Job(args)
    program = job.program()
    answer, tells = os.pipe()
    starter_ended, ends_with_the_starter = os.pipe()
    child = os.fork()
    if child == 0:
        try:
            os.close(answer)
            os.close(ends_with_the_starter)
            os.setsid()
            if os.fork() == 0:
                mind(manager, job, program, tells, starter_ended)
        finally:
            os._exit(0)
    os.close(tells)
    os.waitpid(child, 0)
    with os.fdopen(answer) as pipe:
        said = pipe.read()
    if said != "started":
        raise Refused(said or f"the stand-in could not start {job.name}: see {HERE}/minders.log")


def mind(manager, job, program, tells, starter_ended):
    import signal

    signal.pthread_sigmask(signal.SIG_BLOCK, signal.valid_signals())
    log = os.open(os.path.join(HERE, "minders.log"), os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
    null = os.open("/dev/null", os.O_RDWR)
    for stream, file in ((0, null), (1, null), (2, log)):
        os.dup2(file, stream)
    kept = sorted([tells, starter_ended])
    for before, after in zip([2, *kept], [*kept, os.sysconf("SC_OPEN_MAX")]):
        os.closerange(before + 1, after)
    try:
        Minder(manager, job, program, tells, starter_ended).minds()
    except Exception:
        import traceback

        if os.path.isdir(UNITS):
            traceback.print_exc()


class Minder:
    def __init__(self, manager, job, program, tells, starter_ended):
        import ctypes

        libc = ctypes.CDLL(None, use_errno=True)
        if libc.prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0:
            raise OSError(ctypes.get_errno(), "cannot adopt what the job leaves behind")
        self.owner = manager["owner"]
        self.job = job
        self.main_ended = False
        self.kills_at = None
        self.peak = 0
        with Locked():
            if read(job.name) is not None:
                os.write(
                    tells,
                    f"Failed to start transient service unit: Unit {job.name}{SUFFIX} was already loaded or has a fragment file.".encode(),
                )
                os._exit(0)
            self.unit = {
                "active": "activating",
                "sub": "start",
                "result": "success",
                "code": 0,
                "status": 0,
                "pid": 0,
                "ended_at": "",
                "memory_peak": NOT_SET,
                "cpu_ns": NOT_SET,
                "environment": job.environment,
                "stop_timeout": job.stop_timeout,
                "command": " ".join(job.command),
                "minder": os.getpid(),
                "stop_asked": False,
            }
            write(job.name, self.unit)
            with open(STARTED, "a") as file:
                file.write(f"{job.name}\n")
        own = dict(entry.split("=", 1) for entry in job.environment)
        self.main = os.fork()
        if self.main == 0:
            os.close(tells)
            job.becomes(program, {**manager["environment"], **own}, starter_ended)
        now = time.monotonic()
        self.stops_at = None if job.time_limit is None else now + job.time_limit
        self.records(active="active", sub="running", pid=self.main)
        os.write(tells, b"started")
        os.close(tells)
        os.close(starter_ended)

    def records(self, **changed):
        with Locked():
            self.unit = {**read(self.job.name), **changed}
            write(self.job.name, self.unit)

    def minds(self):
        import signal

        try:
            while self.goes_on():
                times = [at for at in (self.stops_at, self.kills_at) if at is not None]
                wait = min([LOOKS_AGAIN_AFTER, *(at - time.monotonic() for at in times)])
                signal.sigtimedwait({signal.SIGCHLD, signal.SIGUSR1}, max(wait, 0))
        finally:
            while self.sends(signal.SIGKILL):
                time.sleep(0.01)
                self.reaps()

    def goes_on(self):
        if not os.path.isdir(UNITS) or not lives(self.owner):
            return False
        ended = self.reaps()
        processes = processes_below(os.getpid())
        self.peak = max(self.peak, memory_of(processes))
        if ended is not None:
            self.records_the_end(ended)
        active = self.unit["active"]
        if active == "active":
            return self.goes_on_active(processes)
        if self.main_ended and not processes:
            self.unloads_or_fails()
            return False
        if self.kills_at is not None and time.monotonic() >= self.kills_at:
            self.gives_up_stopping()
        return True

    def goes_on_active(self, processes):
        if self.stops_at is not None and time.monotonic() >= self.stops_at:
            self.stops_at = None
            if not self.main_ended:
                self.begins_to_stop(result="timeout")
                return True
        if self.main_ended and self.unit["result"] != "success":
            self.begins_to_stop()
            return True
        with Locked():
            self.unit = read(self.job.name)
            if not self.unit["stop_asked"]:
                if self.main_ended and not processes:
                    self.unit["minder"] = None
                    write(self.job.name, self.unit)
                    return False
                return True
        self.begins_to_stop()
        return True

    def reaps(self):
        ended = None
        while True:
            try:
                pid, status, used = os.wait4(-1, os.WNOHANG)
            except ChildProcessError:
                return ended
            if pid == 0:
                return ended
            if pid == self.main:
                self.peak = max(self.peak, used.ru_maxrss * 1024)
                ended = (status, int((used.ru_utime + used.ru_stime) * 1e9))

    def records_the_end(self, ended):
        import signal

        status, cpu_ns = ended
        self.main_ended = True
        if os.WIFEXITED(status):
            code, number = CLD_EXITED, os.WEXITSTATUS(status)
            result = "success" if number == 0 else "exit-code"
        else:
            number = os.WTERMSIG(status)
            code = CLD_DUMPED if os.WCOREDUMP(status) else CLD_KILLED
            clean = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM, signal.SIGPIPE)
            result = "success" if number in clean else "signal"
            if code == CLD_DUMPED:
                result = "core-dump"
        now = time.time_ns()
        shown = time.strftime("%a %Y-%m-%d %H:%M:%S", time.gmtime(now // 10**9))
        if self.unit["result"] != "success":
            result = self.unit["result"]
        self.records(
            pid=0,
            code=code,
            status=number,
            result=result,
            ended_at=f"{shown}.{now // 1000 % 10**6:06} UTC",
            memory_peak=self.peak,
            cpu_ns=cpu_ns,
            **({"sub": "exited"} if self.unit["active"] == "active" else {}),
        )

    def begins_to_stop(self, **changed):
        import signal

        self.records(active="deactivating", sub="stop-sigterm", **changed)
        self.stops_at = None
        self.kills_at = time.monotonic() + self.job.stop_timeout
        self.sends(signal.SIGTERM, signal.SIGCONT)
        os.kill(os.getpid(), signal.SIGUSR1)

    def gives_up_stopping(self):
        import signal

        self.kills_at = None
        result = "timeout" if self.unit["result"] == "success" else self.unit["result"]
        self.records(sub="final-sigkill", result=result)
        while self.sends(signal.SIGKILL):
            time.sleep(0.01)
            ended = self.reaps()
            if ended is not None:
                self.records_the_end(ended)
        os.kill(os.getpid(), signal.SIGUSR1)

    def sends(self, *signals):
        told = processes_below(os.getpid())
        for pid in told:
            for number in signals:
                try:
                    os.kill(pid, number)
                except ProcessLookupError:
                    break
        return told

    def unloads_or_fails(self):
        if self.unit["result"] == "success":
            with Locked():
                os.unlink(path_of(self.job.name))
        else:
            self.records(active="failed", sub="failed", minder=None)


def quoted(entry):
    if not any(c.isspace() or c in "\"'\\$`" for c in entry):
        return entry
    for special in '\\"$`':
        entry = entry.replace(special, "\\" + special)
    entry = entry.replace("\n", "\\n")
    return f'"{entry}"'


SHOWN = {
    "Id": lambda name, unit: name + SUFFIX,
    "LoadState": lambda name, unit: "loaded" if unit else "not-found",
    "ActiveState": lambda name, unit: unit.get("active", "inactive"),
    "SubState": lambda name, unit: unit.get("sub", "dead"),
    "Result": lambda name, unit: unit.get("result", "success"),
    "ExecMainStatus": lambda name, unit: unit.get("status", 0),
    "ExecMainCode": lambda name, unit: unit.get("code", 0),
    "MainPID": lambda name, unit: unit.get("pid", 0),
    "MemoryCurrent": lambda name, unit: (
        memory_of(processes_below(unit["minder"])) if unit.get("minder") else NOT_SET
    ),
    "MemoryPeak": lambda name, unit: unit.get("memory_peak", NOT_SET),
    "CPUUsageNSec": lambda name, unit: unit.get("cpu_ns", NOT_SET),
    "ExecMainExitTimestamp": lambda name, unit: unit.get("ended_at", ""),
    "TimeoutStopUSec": lambda name, unit: f"{int(unit.get('stop_timeout', 90) * 1000)}ms",
    "Environment": lambda name, unit: " ".join(map(quoted, unit.get("environment", []))),
}


def matching(pattern):
    import fnmatch

    return [
        (name, unit) for name, unit in loaded() if fnmatch.fnmatchcase(name + SUFFIX, pattern)
    ]


def named(word):
    return word.removesuffix(SUFFIX)


def with_a_living_minder(name):
    unit = read(name)
    if unit and unit["minder"] and not lives(unit["minder"]):
        unit = read(name)
        if unit and unit["minder"] and not lives(unit["minder"]):
            raise Refused(f"the process that minds {name} was killed, so how it ends is unknown")
    return unit or {}


def show(properties, words):
    if properties == ["Version"] and not words:
        print("Version=stand-in")
        return
    unknown = [key for key in properties if key not in SHOWN]
    if unknown or not properties or len(words) != 1:
        raise Refused(
            f"the stand-in for systemctl cannot show {unknown or properties} of {words}: {ASK_FOR_THE_REAL_ONE}"
        )
    units = (
        matching(words[0])
        if "*" in words[0]
        else [(named(words[0]), with_a_living_minder(named(words[0])))]
    )
    blocks = (
        "\n".join(f"{key}={SHOWN[key](name, unit)}" for key in properties) for name, unit in units
    )
    print("\n\n".join(blocks))


def list_units(words):
    for pattern in words:
        for name, unit in matching(pattern):
            print(f"{name}{SUFFIX} loaded {unit['active']} {unit['sub']} {unit['command']}")


def stop(name, waits):
    import signal

    with Locked():
        unit = with_a_living_minder(name)
        if not unit:
            raise Refused(f"Failed to stop {name}{SUFFIX}: Unit {name}{SUFFIX} not loaded.", 5)
        if unit["minder"]:
            write(name, {**unit, "stop_asked": True})
            os.kill(unit["minder"], signal.SIGUSR1)
        elif unit["active"] == "active":
            os.unlink(path_of(name))
    while waits and with_a_living_minder(name).get("active", "failed") != "failed":
        time.sleep(0.01)


def reset_failed(name):
    with Locked():
        unit = read(name)
        if unit is None:
            raise Refused(
                f"Failed to reset failed state of unit {name}{SUFFIX}: Unit {name}{SUFFIX} not loaded."
            )
        if unit["active"] == "failed":
            os.unlink(path_of(name))


def show_environment(manager):
    for key, value in manager["environment"].items():
        print(f"{key}={value}")


def systemctl(manager, args):
    properties, words, flags = [], [], set()
    left = iter(args)
    for word in left:
        if word in ("-p", "--property"):
            properties += next(left).split(",")
        elif word.startswith("-"):
            flags.add(word)
        else:
            words.append(word)
    known = {"--user", "--no-block", "--all", "--plain", "--no-legend", "--timestamp=us+utc"}
    verb, words = (words or ["nothing"])[0], words[1:]
    if flags <= known:
        if verb == "show":
            return show(properties, words)
        if verb == "list-units":
            return list_units(words)
        if verb == "show-environment":
            return show_environment(manager)
        if verb == "stop" and len(words) == 1:
            return stop(named(words[0]), "--no-block" not in flags)
        if verb == "reset-failed" and len(words) == 1:
            return reset_failed(named(words[0]))
    raise Refused(
        f"the stand-in for systemctl does not answer {' '.join(args)}: {ASK_FOR_THE_REAL_ONE}"
    )


def answers(manager):
    called = {"systemd-run": start, "systemctl": systemctl}[os.path.basename(sys.argv[0])]
    try:
        called(manager, sys.argv[1:])
    except Refused as refused:
        print(refused, file=sys.stderr)
        sys.exit(refused.code)
