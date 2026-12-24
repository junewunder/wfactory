import importlib
import os
import re
import sys
import time

A_DAY = 24 * 60 * 60


def escaped(text):
    return "".join(
        letter if " " <= letter <= "~" and letter != "\\" else f"\\u{{{ord(letter):x}}}"
        for letter in text
    )


def read(written):
    kind, _, rest = written.partition(" ")
    if kind == "text":
        return re.sub(r"\\u\{([0-9a-f]+)\}", lambda code: chr(int(code[1], 16)), rest[1:-1])
    if kind == "whole":
        return int(rest)
    if kind == "real":
        return float(rest)
    if kind == "truth":
        return rest == "true"
    return None


def said(answer):
    if answer is None:
        return "nothing"
    if isinstance(answer, bool):
        return "truth true" if answer else "truth false"
    if isinstance(answer, str):
        return f'text "{escaped(answer)}"'
    if isinstance(answer, int):
        return "whole " + int.__repr__(answer)
    if isinstance(answer, float):
        return "real " + float.__repr__(answer)
    raise TypeError(f"compare has no way to write down {answer!r}")


class RaisesReached:
    def __init__(self, library):
        from opcode import opmap

        self.library = library
        self.raise_statement = opmap["RAISE_VARARGS"]
        self.reached = set()
        watch = sys.monitoring
        watch.use_tool_id(watch.DEBUGGER_ID, "raises reached")
        for event in (watch.events.RAISE, watch.events.RERAISE):
            watch.register_callback(watch.DEBUGGER_ID, event, self.raised)
        watch.set_events(watch.DEBUGGER_ID, watch.events.RAISE | watch.events.RERAISE)

    def raised(self, code, offset, _):
        if code.co_code[offset] == self.raise_statement:
            line, _, column, _ = list(code.co_positions())[offset // 2]
            file = os.path.relpath(code.co_filename, self.library)
            self.reached.add(f"{line}:{column}:{file}")

    def said(self):
        reached, self.reached = self.reached, set()
        return said("\n".join(sorted(reached)))


def answer_each_input(original, channel, raises):
    with open(channel, "w", encoding="ascii", closefd=False) as answers:
        print("ready", file=answers, flush=True)
        for line in open(channel, encoding="ascii", closefd=False):
            given = [read(value) for value in line.removesuffix("\n").split("\t")]
            try:
                answer = original(*given)
            except BaseException as error:
                written = "raises " + escaped(type(error).__name__)
            else:
                written = said(answer)
            if raises:
                written = raises.said()
            print(written, file=answers, flush=True)


def clock_is_ahead(seconds):
    expected = os.stat(__file__).st_mtime + seconds
    clocks = [time.time(), time.mktime(time.localtime())]
    return all(abs(clock - expected) < A_DAY for clock in clocks)


channel = os.dup(0)
os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
library, module, function, ahead, says = sys.argv[1:]
if not clock_is_ahead(int(ahead)):
    sys.exit(f"its clock could not be set {ahead} seconds ahead")
sys.path.insert(0, library)
original = getattr(importlib.import_module(module), function)
answer_each_input(original, channel, RaisesReached(library) if says == "raises" else None)
