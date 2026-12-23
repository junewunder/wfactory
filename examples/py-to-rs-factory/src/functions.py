import ast
import builtins
import collections
import datetime
import decimal
import fractions
import hashlib
import importlib.machinery
import inspect
import json
import os
import re
import struct
import sys
import warnings
from dataclasses import dataclass, field, replace

Definition = (ast.FunctionDef, ast.AsyncFunctionDef)
Comprehension = (ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp)

SAME_EVERY_TIME_BUILTINS = set(
    "NotImplemented Ellipsis abs all any ascii bin bool bytearray bytes callable chr classmethod "
    "complex dict divmod enumerate filter float format frozenset hasattr hex int isinstance "
    "issubclass iter len list map max memoryview min next object oct ord pow property range repr "
    "reversed round set slice sorted staticmethod str sum super tuple type zip".split()
)
SAME_EVERY_TIME_MODULES = set(
    "__future__ base64 binascii bisect cmath collections colorsys copy dataclasses datetime "
    "decimal difflib enum fractions functools hashlib heapq html itertools json keyword math "
    "numbers operator re statistics string struct textwrap typing unicodedata urllib.parse "
    "zlib".split()
) | {
    f"os.path.{name}"
    for name in (
        "basename commonpath commonprefix dirname isabs join normpath split splitext".split()
    )
}
READS_THE_CLOCK = {
    f"datetime.{name}"
    for name in "date.today date.fromtimestamp datetime.today datetime.now datetime.utcnow "
    "datetime.fromtimestamp".split()
}
DRAWS_AT_RANDOM = {"random", "secrets", "uuid", "os.urandom"}
HIDES_WHAT_IT_CALLS = {
    f"builtins.{name}"
    for name in "__import__ compile eval exec getattr globals locals object.__getattribute__ "
    "vars".split()
} | {"importlib", "operator.attrgetter", "operator.methodcaller", "sys.modules"}
BINDS_NAMES_ANYWHERE = {"builtins.exec", "builtins.globals", "sys.modules"}
BINDS_NAMES_IN_A_MODULE = {
    f"builtins.{name}" for name in "delattr eval locals setattr vars".split()
}
NEEDS_THE_CLOCK_OR_ZONE = {
    "astimezone", "ctime", "fromtimestamp", "now", "timestamp", "today", "utcnow",
}
HIDES_WHAT_IT_RUNS = {
    "__getattribute__", "__init_subclass__", "__new__", "__reduce__", "__reduce_ex__",
    "__subclasshook__",
}
KNOWN_METHODS = {
    name
    for known in (
        str, bytes, bytearray, int, float, complex, list, tuple, dict, set, frozenset, range,
        slice, BaseException, re.Pattern, re.Match, decimal.Decimal, fractions.Fraction,
        datetime.date, datetime.datetime, datetime.time, datetime.timedelta, collections.Counter,
        collections.OrderedDict, collections.defaultdict, collections.deque, struct.Struct,
        type(hashlib.sha256()),
    )
    for name in dir(known)
    if inspect.isroutine(getattr(known, name))
} - NEEDS_THE_CLOCK_OR_ZONE - HIDES_WHAT_IT_RUNS
CHANGES_ITS_OBJECT = set(
    "add add_note append appendleft clear difference_update discard extend extendleft insert "
    "intersection_update move_to_end pop popitem popleft remove resize reverse rotate setdefault "
    "sort subtract symmetric_difference_update take_bytes update with_traceback __delattr__ "
    "__delitem__ __iadd__ __iand__ __imul__ __init__ __ior__ __isub__ __ixor__ __next__ "
    "__setattr__ __setitem__ __setstate__".split()
)
CHANGES_AN_ARGUMENT = {
    **{f"builtins.{name}": (0, None) for name in "delattr next setattr".split()},
    **{f"bisect.{name}": (0, "a") for name in "insort insort_left insort_right".split()},
    **{
        f"heapq.{name}": (0, None)
        for name in "heapify heapify_max heappop heappop_max heappush heappush_max heappushpop "
        "heappushpop_max heapreplace heapreplace_max".split()
    },
    **{
        f"operator.{written}": (0, None)
        for name in "delitem iadd iand iconcat ifloordiv ilshift imatmul imod imul ior ipow "
        "irshift isub itruediv ixor setitem".split()
        for written in (name, f"__{name}__")
    },
    "functools.update_wrapper": (0, "wrapper"),
    "random.shuffle": (0, "x"),
    "struct.Struct.pack_into": (1, None),
    "struct.pack_into": (1, None),
}
A_METHOD_CHANGES_AN_ARGUMENT = {"pack_into": (0, None)}
CALLS_AN_ARGUMENT = {
    **{f"builtins.{name}": (0,) for name in "filter map".split()},
    **{f"builtins.{name}": ("key",) for name in "list.sort max min sorted".split()},
    **{
        f"bisect.{name}": ("key",)
        for name in "bisect bisect_left bisect_right insort insort_left insort_right".split()
    },
    **{f"heapq.{name}": (2, "key") for name in "nlargest nsmallest".split()},
    **{
        f"itertools.{name}": (0,) for name in "dropwhile filterfalse starmap takewhile".split()
    },
    **{f"json.{name}": ("cls", "default") for name in "JSONEncoder dump dumps".split()},
    **{
        f"json.{name}": tuple(
            "array_hook cls object_hook object_pairs_hook parse_constant parse_float "
            "parse_int".split()
        )
        for name in "JSONDecoder load loads".split()
    },
    **{f"re.{name}": (1, "repl") for name in "Pattern.sub Pattern.subn sub subn".split()},
    "collections.defaultdict": (0,),
    "dataclasses.asdict": ("dict_factory",),
    "dataclasses.astuple": ("tuple_factory",),
    "dataclasses.field": ("default_factory",),
    "dataclasses.make_dataclass": ("decorator",),
    "difflib.Differ": (0, 1, "linejunk", "charjunk"),
    "difflib.HtmlDiff": (2, 3, "linejunk", "charjunk"),
    "difflib.SequenceMatcher": (0, "isjunk"),
    "difflib.diff_bytes": (0, "dfunc"),
    "difflib.ndiff": (2, 3, "linejunk", "charjunk"),
    "functools.cmp_to_key": (0, "mycmp"),
    "functools.partial": (0,),
    "functools.partialmethod": (0,),
    "functools.reduce": (0,),
    "hashlib.file_digest": (1,),
    "heapq.merge": ("key",),
    "itertools.accumulate": (1, "func"),
    "itertools.groupby": (1, "key"),
    "operator.call": (0,),
    "textwrap.indent": (2, "predicate"),
    "urllib.parse.urlencode": (5, "quote_via"),
}
A_METHOD_CALLS_AN_ARGUMENT = {"sort": ("key",), "sub": (0, "repl"), "subn": (0, "repl")}
MAKES_A_FUNCTION = {"functools.cmp_to_key", "functools.partial", "operator.itemgetter"}
USED_UP_BY_READING = {
    f"builtins.{name}" for name in "enumerate filter iter map reversed zip".split()
} | {"heapq.merge", "itertools", "re.finditer"}
A_METHOD_IS_USED_UP_BY_READING = {"elements", "finditer", "iter_unpack", "__iter__", "__reversed__"}
GIVES_TEXT = {
    f"builtins.{name}" for name in "ascii bin bytes chr format hex oct repr str".split()
} | {"html.escape", "html.unescape", "json.dumps", "re.escape", "re.sub"} | {
    f"textwrap.{name}" for name in "dedent fill indent shorten".split()
}
A_METHOD_GIVES_TEXT = set(
    "capitalize casefold center decode encode expand expandtabs format format_map group hex "
    "hexdigest isoformat join ljust lower lstrip removeprefix removesuffix replace rjust rstrip "
    "strftime strip sub swapcase title translate upper zfill".split()
)
GIVES_A_VALUE_THAT_NEVER_CHANGES = GIVES_TEXT | {
    f"builtins.{name}"
    for name in "abs bool complex float frozenset hash int len ord pow range round tuple".split()
} | {
    "datetime.date", "datetime.datetime", "datetime.time", "datetime.timedelta",
    "decimal.Decimal", "fractions.Fraction", "re.compile",
}
SET_BY_PYTHON = {"__name__", "__doc__", "__package__", "__debug__"}


@dataclass(frozen=True)
class InModule:
    module: str


@dataclass(frozen=True)
class InLibrary:
    module: str
    name: str
    rest: tuple = ()


@dataclass(frozen=True)
class Outside:
    path: str


@dataclass(frozen=True)
class MadeOnce:
    parameter: str
    is_used_up_by_reading: bool


@dataclass(frozen=True)
class Local:
    rest: tuple = ()
    body_is_read: bool = False
    value: ast.AST | None = None
    default: MadeOnce | InLibrary | None = None


@dataclass(frozen=True)
class Unknown:
    pass


@dataclass
class Binding:
    kind: str
    node: ast.AST
    line: int
    value: ast.AST | None = None
    only_if: int | None = None
    source: tuple = ()
    exported: bool = False


@dataclass
class Module:
    name: str
    file: str
    is_package: bool
    tree: ast.Module
    bindings: dict = field(default_factory=dict)
    stars: list = field(default_factory=list)
    listed: list | None = None
    listed_at: int = 0
    not_listable: list = field(default_factory=list)

    @property
    def is_public(self):
        return not any(part.startswith("_") for part in self.name.split("."))


def written(node):
    return ast.unparse(node)


def dotted(node):
    attributes = []
    while isinstance(node, ast.Attribute):
        attributes.append(node.attr)
        node = node.value
    return (node.id, attributes[::-1]) if isinstance(node, ast.Name) else None


def pattern_names(node):
    if isinstance(node, (ast.MatchAs, ast.MatchStar)):
        return [node.name] if node.name else []
    if isinstance(node, ast.MatchMapping):
        return [node.rest] if node.rest else []
    return []


def imports(node, module):
    if isinstance(node, ast.Import):
        for alias in node.names:
            source = ("path", alias.name if alias.asname else alias.name.split(".")[0])
            yield alias.asname or source[1], Binding(
                "import", node, node.lineno, source=source, exported=alias.asname == alias.name
            )
        return
    origin = node.module or ""
    if node.level:
        package = module.name.split(".")
        up = node.level - module.is_package
        package = package[: len(package) - up] if up else package
        origin = ".".join([*package, *([node.module] if node.module else [])])
    for alias in node.names:
        yield alias.asname or alias.name, Binding(
            "import",
            node,
            node.lineno,
            source=("from", origin, alias.name),
            exported=alias.asname == alias.name,
        )


def own_nodes(roots):
    waiting = list(roots)[::-1]
    while waiting:
        node = waiting.pop()
        yield node
        if not isinstance(node, (*Definition, ast.ClassDef, ast.Lambda)):
            waiting.extend(list(ast.iter_child_nodes(node))[::-1])


def runs_only_as_a_program(test):
    return (
        isinstance(test, ast.Compare)
        and dotted(test.left) == ("__name__", [])
        and isinstance(test.ops[0], ast.Eq)
        and isinstance(test.comparators[0], ast.Constant)
        and test.comparators[0].value == "__main__"
    )


def stored_names(node, inside_comprehension=False):
    if isinstance(node, ast.Name):
        if isinstance(node.ctx, (ast.Store, ast.Del)) and not inside_comprehension:
            yield node.id
        return
    if isinstance(node, ast.NamedExpr):
        yield node.target.id
        yield from stored_names(node.value, inside_comprehension)
        return
    if isinstance(node, (*Definition, ast.ClassDef, ast.Lambda)):
        return
    yield from pattern_names(node)
    if isinstance(node, ast.ExceptHandler) and node.name:
        yield node.name
    inside = inside_comprehension or isinstance(node, Comprehension)
    for child in ast.iter_child_nodes(node):
        yield from stored_names(child, inside)


class Collector:
    def __init__(self, module):
        self.module = module
        self.block(module.tree.body, None)
        for node in ast.walk(module.tree):
            if isinstance(node, ast.Global):
                for name in node.names:
                    if name not in module.bindings:
                        self.bind(name, Binding("value", node, node.lineno))
        self.read_all()

    def bind(self, name, binding):
        self.module.bindings.setdefault(name, []).append(binding)

    def block(self, statements, only_if):
        for node in statements:
            self.statement(node, only_if)

    def statement(self, node, only_if):
        line = node.lineno
        if isinstance(node, (*Definition, ast.ClassDef)):
            kind = "class" if isinstance(node, ast.ClassDef) else "function"
            self.bind(node.name, Binding(kind, node, line, only_if=only_if))
        elif isinstance(node, (ast.Import, ast.ImportFrom)):
            for name, binding in imports(node, self.module):
                binding.only_if = only_if
                if name == "*":
                    self.module.stars.append(binding)
                else:
                    self.bind(name, binding)
        elif isinstance(node, ast.If):
            for name in stored_names(node.test):
                self.bind(name, Binding("value", node.test, line, only_if=only_if))
            if runs_only_as_a_program(node.test):
                self.block(node.orelse, only_if)
            else:
                self.block(node.body, line)
                self.block(node.orelse, line)
        elif isinstance(node, (ast.Assign, ast.AnnAssign)):
            targets = node.targets if isinstance(node, ast.Assign) else [node.target]
            if node.value is None:
                return
            for target in targets:
                value = node.value if isinstance(target, ast.Name) else None
                for name in stored_names(target):
                    self.bind(name, Binding("value", node, line, value, only_if))
            for name in stored_names(node.value):
                self.bind(name, Binding("value", node, line, only_if=only_if))
        elif isinstance(node, ast.TypeAlias):
            self.bind(node.name.id, Binding("value", node, line, only_if=only_if))
        else:
            self.compound(node, only_if)

    def compound(self, node, only_if):
        for child in ast.iter_child_nodes(node):
            if isinstance(child, ast.stmt):
                self.statement(child, node.lineno)
            elif isinstance(child, (ast.ExceptHandler, ast.match_case)):
                if isinstance(child, ast.match_case):
                    for name in stored_names(child.pattern):
                        self.bind(
                            name,
                            Binding("value", child.pattern, node.lineno, only_if=node.lineno),
                        )
                self.block(child.body, node.lineno)
            else:
                for name in stored_names(child):
                    self.bind(name, Binding("value", node, node.lineno, only_if=only_if))

    def read_all(self):
        module = self.module
        for node in module.tree.body:
            if isinstance(node, ast.Expr) and isinstance(node.value, ast.Call):
                called = dotted(node.value.func)
                if called and called[0] == "__all__":
                    module.not_listable.append((node, node.lineno))
        listed = []
        for binding in module.bindings.get("__all__", []):
            names = getattr(binding.node, "value", None)
            if isinstance(names, (ast.List, ast.Tuple)) and all(
                isinstance(name, ast.Constant) and isinstance(name.value, str)
                for name in names.elts
            ):
                listed.extend(name.value for name in names.elts)
                module.listed_at = binding.line
            else:
                module.not_listable.append((binding.node, binding.line))
        if "__all__" in module.bindings and not module.not_listable:
            module.listed = list(dict.fromkeys(listed))


class Library:
    def __init__(self, root):
        self.modules = {}
        self.without_source = []
        self.following = set()
        if os.path.exists(os.path.join(root, "__init__.py")):
            holder = os.path.normpath(os.path.join(root, os.pardir))
            sys.exit(f"it is itself a package: name the folder that holds it, {holder}")
        for directory, below, files in os.walk(root, onerror=fail_to_read):
            below[:] = sorted(
                name for name in below if name != "__pycache__" and not name.startswith(".")
            )
            for file in sorted(files):
                self.take(root, os.path.join(directory, file))
        if not self.modules:
            sys.exit("it holds no Python source: name the folder the library's packages are in")
        for name in list(self.modules):
            for end in range(1, name.count(".") + 1):
                package = name.rsplit(".", end)[0]
                if package not in self.modules:
                    self.modules[package] = Module(package, "", True, ast.Module([], []))
        self.tops = {name.split(".")[0] for name in self.modules}
        self.methods = {
            inner.name
            for module in self.modules.values()
            for node in ast.walk(module.tree)
            if isinstance(node, ast.ClassDef)
            for inner in node.body
            if isinstance(inner, Definition) and not inner.name.startswith("__")
        }
        for module in self.modules.values():
            Collector(module)

    def take(self, root, path):
        file = os.path.relpath(path, root)
        compiled = [*importlib.machinery.EXTENSION_SUFFIXES, ".pyc", ".pyd", ".so"]
        suffix = next((end for end in compiled if file.endswith(end)), None)
        if suffix:
            self.without_source.append((file[: -len(suffix)].replace(os.sep, "."), file))
        if not file.endswith(".py"):
            return
        parts = file[: -len(".py")].split(os.sep)
        is_package = parts[-1] == "__init__" and len(parts) > 1
        name = ".".join(parts[:-1] if is_package else parts)
        with open(path, "rb") as source:
            try:
                tree = ast.parse(source.read(), file)
            except (SyntaxError, ValueError) as error:
                sys.exit(f"{file} is not Python that this Python reads: {error}")
        self.modules[name] = Module(name, file, is_package, tree)

    def at_path(self, path):
        first, *rest = path.split(".")
        found = InModule(first) if first in self.tops else Outside(first)
        for name in rest:
            found = self.attribute(found, name)
        return found

    def imported(self, binding):
        if binding.source[0] == "path":
            return self.at_path(binding.source[1])
        _, origin, name = binding.source
        if origin in self.modules:
            return self.attribute(InModule(origin), name)
        if origin.split(".")[0] in self.tops or not origin:
            return Unknown()
        return Outside(f"{origin}.{name}")

    def attribute(self, found, name):
        match found:
            case InModule(module):
                bound = self.lookup(module, name)
                if bound is not None:
                    return bound
                below = f"{module}.{name}"
                return InModule(below) if below in self.modules else Unknown()
            case InLibrary(module, bound, rest):
                return InLibrary(module, bound, (*rest, name))
            case Outside(path):
                return Outside(f"{path}.{name}")
            case Local(rest):
                return replace(found, rest=(*rest, name), value=None)
        return found

    def lookup(self, module, name):
        here = InLibrary(module, name)
        if here in self.following:
            return here
        self.following.add(here)
        try:
            return self.follow(self.modules[module], name, here)
        finally:
            self.following.discard(here)

    def follow(self, module, name, here):
        bindings = module.bindings.get(name)
        if not bindings:
            star = self.star_giving(module, name)
            if star is None:
                return None
            return here if star.only_if else self.lookup(star.source[1], name)
        if len(bindings) > 1 or bindings[0].only_if:
            return here
        if bindings[0].kind == "import":
            return self.imported(bindings[0])
        path = dotted(bindings[0].value) if bindings[0].value else None
        if path:
            found = self.in_module(module, path[0])
            for attribute in path[1]:
                found = self.attribute(found, attribute)
            if isinstance(found, (InModule, Outside)) or (
                isinstance(found, InLibrary) and not found.rest
            ):
                return found
        return here

    def star_giving(self, module, name):
        for star in module.stars[::-1]:
            origin = star.source[1]
            if origin in self.modules and name in self.exported(origin):
                return star
        return None

    def is_from_library(self, found):
        if isinstance(found, InModule):
            return not self.modules[found.module].is_public
        return isinstance(found, (InLibrary, Unknown))

    def in_module(self, module, name):
        found = self.lookup(module.name, name)
        if found is not None:
            return found
        if name in SET_BY_PYTHON:
            return Local(body_is_read=True)
        if hasattr(builtins, name) and not self.unread_stars(module):
            return Outside(f"builtins.{name}")
        return Unknown()

    def unread_stars(self, module, seen=()):
        found = []
        for star in module.stars:
            origin = star.source[1]
            if origin not in self.modules or (
                origin not in seen
                and self.unread_stars(self.modules[origin], (*seen, module.name))
            ):
                found.append(star)
        return found

    def exported(self, name, seen=()):
        module = self.modules[name]
        if module.listed is not None:
            return module.listed
        names = [name for name in module.bindings if not name.startswith("_")]
        for star in module.stars:
            origin = star.source[1]
            if origin in self.modules and origin not in seen:
                names.extend(self.exported(origin, (*seen, name)))
        return list(dict.fromkeys(names))


def fail_to_read(error):
    sys.exit(str(error))


class Scope:
    def __init__(self, module, body, arguments=None, is_class=False):
        self.is_class = is_class
        self.names = {}
        self.of_module = set()
        self.first = None
        self.methods = set()
        self.defaults = {}
        if arguments:
            every = [*arguments.posonlyargs, *arguments.args, *arguments.kwonlyargs]
            self.first = every[0].arg if every else None
            for given in (*every, arguments.vararg, arguments.kwarg):
                if given:
                    self.add(given.arg, None)
        outer = set()
        assigned = {}
        for node in own_nodes(body):
            if isinstance(node, Definition):
                self.add(node.name, node)
                if is_class:
                    self.methods.add(node.name)
            elif isinstance(node, ast.ClassDef):
                self.add(node.name, None)
            elif isinstance(node, ast.Global):
                self.of_module.update(node.names)
            elif isinstance(node, ast.Nonlocal):
                outer.update(node.names)
            elif isinstance(node, (ast.Import, ast.ImportFrom)):
                for name, binding in imports(node, module):
                    self.add(name, binding)
            elif isinstance(node, (ast.Assign, ast.AnnAssign)):
                for target in node.targets if isinstance(node, ast.Assign) else [node.target]:
                    if isinstance(target, ast.Name):
                        assigned[target.id] = node.value
        stores = collections.Counter(name for node in body for name in stored_names(node))
        for name, times in stores.items():
            for _ in range(times):
                self.add(name, assigned.get(name) if times == 1 else None)
        for node in (inner for root in body for inner in ast.walk(root)):
            for name in node.names if isinstance(node, ast.Nonlocal) else ():
                if name in self.names:
                    self.add(name, None)
        for name in self.of_module | outer:
            self.names.pop(name, None)

    def add(self, name, bound):
        self.names.setdefault(name, []).append(bound)


class Reader(ast.NodeVisitor):
    def __init__(self, library, module):
        self.library = library
        self.module = module
        self.scopes = []
        self.depth = 0
        self.needs = {}
        self.outside = {}
        self.not_understood = {}
        self.raises = []
        self.changes = {}
        self.changed_defaults = {}
        self.binds_names = {}

    def resolve(self, name):
        for scope in self.scopes[::-1]:
            if scope.is_class and scope is not self.scopes[-1]:
                continue
            if name in scope.of_module:
                break
            if name in scope.names:
                bound = scope.names[name]
                if len(bound) == 1 and isinstance(bound[0], Binding):
                    return self.library.imported(bound[0])
                only = bound[0] if len(bound) == 1 else None
                is_defined = isinstance(only, Definition) and not only.decorator_list
                return Local(
                    body_is_read=is_defined or isinstance(only, ast.Lambda),
                    value=only if isinstance(only, ast.expr) else None,
                    default=scope.defaults.get(name),
                )
        return self.library.in_module(self.module, name)

    def at(self, path):
        found = self.resolve(path[0])
        for name in path[1]:
            found = self.library.attribute(found, name)
        return found

    def need(self, found, called):
        key = (found.module, found.name)
        self.needs[key] = self.needs.get(key, False) or called

    def change(self, found, line):
        self.need(found, False)
        self.changes.setdefault((found.module, found.name), line)

    def change_held(self, found, line):
        if isinstance(found, Local):
            found = found.default
        if isinstance(found, MadeOnce):
            self.changed_defaults.setdefault(found.parameter, line)
        elif isinstance(found, InLibrary) and self.depth:
            self.change(found, line)

    def unclear(self, node):
        self.not_understood.setdefault((node.lineno, written(node)))

    def refer(self, node, call=None):
        found = self.at(dotted(node))
        match found:
            case InLibrary(module, name, rest):
                self.need(found, call is not None and not rest)
                if self.is_used_up_by_reading(found):
                    self.change_held(found, node.lineno)
                if rest and not self.is_class(module, name):
                    if call:
                        self.method(rest[-1], call, found)
                    elif rest[-1] in CHANGES_ITS_OBJECT:
                        self.change_held(found, node.lineno)
            case InModule():
                if call:
                    self.unclear(call)
            case Outside(path):
                self.leave(path, node, call)
            case Local(rest, body_is_read):
                if self.is_used_up_by_reading(found.default) or (
                    rest and not call and rest[-1] in CHANGES_ITS_OBJECT
                ):
                    self.change_held(found, node.lineno)
                if call and rest:
                    if not self.is_own_method(node):
                        self.method(rest[-1], call, found)
                elif call and not body_is_read:
                    self.unclear(call)
            case Unknown():
                self.unclear(call or node)

    def leave(self, path, node, call):
        if path in BINDS_NAMES_ANYWHERE or (not self.depth and path in BINDS_NAMES_IN_A_MODULE):
            self.binds_names.setdefault((node.lineno, written(call or node)))
        if within(path, HIDES_WHAT_IT_CALLS):
            self.unclear(call or node)
        elif path in READS_THE_CLOCK or within(path, {"time"}):
            self.outside.setdefault(("reads_the_clock", path, node.lineno))
        elif within(path, DRAWS_AT_RANDOM):
            self.outside.setdefault(("draws_at_random", path, node.lineno))
        elif not is_same_every_time(path):
            self.outside.setdefault(("outside", path.removeprefix("builtins."), node.lineno))

    def is_class(self, module, name):
        return any(
            binding.kind == "class"
            for binding in self.library.modules[module].bindings.get(name, [])
        )

    def values(self, found):
        home = self.library.modules[found.module]
        for binding in home.bindings.get(found.name, []):
            value = getattr(binding.node, "value", None)
            if isinstance(value, ast.expr):
                yield Reader(self.library, home), value

    def is_used_up_by_reading(self, found):
        if isinstance(found, MadeOnce):
            return found.is_used_up_by_reading
        return isinstance(found, InLibrary) and any(
            home.gives_an_iterator(value) for home, value in self.values(found)
        )

    def gives_an_iterator(self, value):
        if not isinstance(value, ast.Call):
            return isinstance(value, ast.GeneratorExp)
        path = self.outside_path(value.func)
        if path:
            return within(path, USED_UP_BY_READING)
        return self.is_method(value.func) and value.func.attr in A_METHOD_IS_USED_UP_BY_READING

    def can_change(self, value):
        return any(
            isinstance(node, (ast.List, ast.Dict, ast.Set, *Comprehension))
            or (
                isinstance(node, ast.Call)
                and self.outside_path(node.func) not in GIVES_A_VALUE_THAT_NEVER_CHANGES
            )
            for node in ast.walk(value)
        )

    def is_text(self, node, seen=()):
        if node in seen:
            return False
        seen = (*seen, node)
        if isinstance(node, (ast.Constant, ast.JoinedStr, ast.BinOp)):
            return True
        if isinstance(node, ast.IfExp):
            return self.is_text(node.body, seen) and self.is_text(node.orelse, seen)
        if isinstance(node, ast.BoolOp):
            return all(self.is_text(value, seen) for value in node.values)
        if isinstance(node, ast.Subscript):
            return isinstance(node.slice, ast.Slice)
        if isinstance(node, ast.Call):
            path = self.outside_path(node.func)
            if path:
                return path in GIVES_TEXT
            return (
                self.is_method(node.func)
                and node.func.attr in A_METHOD_GIVES_TEXT - self.library.methods
            )
        match self.at(dotted(node)) if dotted(node) else None:
            case Local(value=ast.expr() as value):
                return self.is_text(value, seen)
            case InLibrary(rest=()) as found:
                given = list(self.values(found))
                return len(given) == 1 and given[0][0].is_text(given[0][1], seen)
        return False

    def is_method(self, called):
        if not isinstance(called, ast.Attribute):
            return False
        return not dotted(called) or bool(getattr(self.at(dotted(called)), "rest", ()))

    def outside_path(self, node):
        path = dotted(node)
        found = self.at(path) if path else None
        return found.path if isinstance(found, Outside) else None

    def is_plain_class(self, node):
        path = dotted(node) if node else None
        found = self.at(path) if path else None
        if not isinstance(found, InLibrary) or found.rest:
            return False
        bindings = self.library.modules[found.module].bindings.get(found.name, [])
        return len(bindings) == 1 and all(
            binding.kind == "class"
            and not binding.node.decorator_list
            and not any(isinstance(inner, Definition) for inner in binding.node.body)
            for binding in bindings
        )

    def is_own_method(self, node):
        root, attributes = dotted(node)
        within_class = [
            method
            for around, method in zip(self.scopes, self.scopes[1:])
            if around.is_class and method.first == root and attributes[0] in around.methods
        ]
        return bool(within_class) and len(attributes) == 1

    def method(self, name, call, receiver=None):
        if name in self.library.methods or name not in KNOWN_METHODS:
            self.unclear(call)
        elif name in CHANGES_ITS_OBJECT:
            self.change_held(receiver, call.lineno)

    def visit_Call(self, node):
        self.calls(node.func, node)
        self.change_arguments(node)
        handed_on = self.called_arguments(node.func, node.args, node.keywords, node)
        for given in (*node.args, *node.keywords):
            value = given.value if isinstance(given, ast.keyword) else given
            if any(value is called for called in handed_on):
                self.handed_on(value, node)
            else:
                self.visit(value)

    def calls(self, called, node):
        if dotted(called):
            self.refer(called, node)
        elif isinstance(called, ast.Attribute):
            self.method(called.attr, node)
            self.changed_through(called.value, called.attr in CHANGES_ITS_OBJECT)
            self.visit(called.value)
        elif isinstance(called, ast.Lambda):
            self.visit(called)
        else:
            self.unclear(node)
            hidden = self.outside_path(called.func) if isinstance(called, ast.Call) else None
            if hidden and within(hidden, HIDES_WHAT_IT_CALLS):
                self.visit_arguments(called)
            else:
                self.visit(called)

    def called_places(self, called):
        path = self.outside_path(called)
        if path:
            return CALLS_AN_ARGUMENT.get(path, ())
        return A_METHOD_CALLS_AN_ARGUMENT.get(called.attr, ()) if self.is_method(called) else ()

    def may_call_a_later_argument(self, called, args=(), keywords=()):
        places = self.called_places(called)
        by_order = [place for place in places if isinstance(place, int)]
        return bool(by_order) and not (
            any(place < len(args) for place in by_order)
            or any(given.arg in places for given in keywords)
        )

    def called_arguments(self, function, args, keywords, call):
        path = self.outside_path(function)
        places = self.called_places(function)
        if path == "builtins.iter" and len(args) == 2:
            places = (0,)
        called = []
        for place in places:
            if isinstance(place, int):
                called.extend(args[place : place + 1])
                if any(isinstance(given, ast.Starred) for given in args[: place + 1]):
                    self.unclear(call)
            else:
                called.extend(given.value for given in keywords if given.arg == place)
                if any(given.arg is None for given in keywords):
                    self.unclear(call)
        if path == "functools.partial" and args:
            called.extend(self.called_arguments(args[0], args[1:], keywords, call))
            if self.may_call_a_later_argument(args[0], args[1:], keywords):
                self.unclear(call)
        return [given for given in called if not isinstance(given, ast.Starred)]

    def handed_on(self, given, call):
        if isinstance(given, ast.IfExp):
            self.visit(given.test)
            self.handed_on(given.body, call)
            self.handed_on(given.orelse, call)
        elif isinstance(given, ast.BoolOp):
            for value in given.values:
                self.handed_on(value, call)
        elif isinstance(given, ast.Call) and self.outside_path(given.func) in MAKES_A_FUNCTION:
            self.visit(given)
        elif self.is_text(given):
            self.visit(given)
        else:
            self.calls(given, call)
            if not self.is_filled_by(given, call) and self.may_call_a_later_argument(given):
                self.unclear(call)

    def is_filled_by(self, given, call):
        return (
            isinstance(call, ast.Call)
            and self.outside_path(call.func) == "functools.partial"
            and given is call.args[0]
        )

    def change_arguments(self, call):
        changed = changed_argument(self.outside_path(call.func))
        if self.is_method(call.func):
            changed = changed or A_METHOD_CHANGES_AN_ARGUMENT.get(call.func.attr)
        if changed:
            place, named = changed
            for given in call.args[place : place + 1]:
                self.changed_through(given, True)
            for given in call.keywords:
                if named and given.arg == named:
                    self.changed_through(given.value, True)
            return
        given = [*call.args, *(named.value for named in call.keywords)]
        if any(changed_argument(self.outside_path(value)) for value in given):
            for value in given:
                for node in ast.walk(value):
                    if isinstance(node, ast.Name) and self.holds_a_value(self.at((node.id, []))):
                        self.changed_through(node, True)

    def holds_a_value(self, found):
        if isinstance(found, Local):
            return found.default is not None
        return isinstance(found, InLibrary) and any(
            binding.kind == "value" and not isinstance(binding.value, ast.Lambda)
            for binding in self.library.modules[found.module].bindings.get(found.name, [])
        )

    def visit_arguments(self, call):
        for given in (*call.args, *call.keywords):
            self.visit(given)

    def visit_Name(self, node):
        if isinstance(node.ctx, ast.Load):
            self.refer(node)
        elif self.scopes and node.id in self.scopes[-1].of_module:
            self.change(InLibrary(self.module.name, node.id), node.lineno)

    def visit_Attribute(self, node):
        stores = not isinstance(node.ctx, ast.Load)
        path = dotted(node)
        if stores and path:
            owner = self.at((path[0], path[1][:-1]))
            if isinstance(owner, InModule):
                if node.attr in self.library.modules[owner.module].bindings:
                    self.change(InLibrary(owner.module, node.attr), node.lineno)
            elif isinstance(owner, Outside):
                self.outside.setdefault(("outside", f"{owner.path}.{node.attr}", node.lineno))
        if stores:
            self.changed_through(node.value, True)
            self.visit(node.value)
        elif path:
            self.refer(node)
        else:
            self.changed_through(node.value, node.attr in CHANGES_ITS_OBJECT)
            self.visit(node.value)

    def visit_Subscript(self, node):
        self.changed_through(node.value, not isinstance(node.ctx, ast.Load))
        self.visit(node.value)
        self.visit(node.slice)

    def changed_through(self, node, is_changed):
        while isinstance(node, (ast.Subscript, ast.Attribute)) and not dotted(node):
            node = node.value
        if is_changed and dotted(node):
            self.change_held(self.at(dotted(node)), node.lineno)

    def visit_AugAssign(self, node):
        if isinstance(node.target, ast.Name):
            found = self.resolve(node.target.id)
            if isinstance(found, Local):
                self.change_held(found, node.lineno)
        self.generic_visit(node)

    def apply(self, node):
        for applied in (*node.decorator_list, *getattr(node, "bases", ())):
            if self.depth:
                self.handed_on(applied, applied)
            else:
                self.visit(applied)

    def visit_FunctionDef(self, node):
        self.apply(node)
        self.enter(node.args, node.body)

    visit_AsyncFunctionDef = visit_FunctionDef

    def visit_Lambda(self, node):
        self.enter(node.args, [node.body])

    def enter(self, arguments, body):
        for default in (*arguments.defaults, *arguments.kw_defaults):
            if default:
                self.visit(default)
        scope = Scope(self.module, body, arguments)
        scope.defaults = self.kept_defaults(arguments, scope)
        self.depth += 1
        self.inside(scope, body)
        self.depth -= 1

    def kept_defaults(self, arguments, scope):
        by_order = [*arguments.posonlyargs, *arguments.args]
        by_order = by_order[len(by_order) - len(arguments.defaults) :]
        kept = {}
        for given, default in (
            *zip(by_order, arguments.defaults),
            *zip(arguments.kwonlyargs, arguments.kw_defaults),
        ):
            found = self.at(dotted(default)) if default and dotted(default) else None
            if isinstance(found, Local):
                found = found.default
            if isinstance(found, MadeOnce):
                kept[given.arg] = found
            elif isinstance(found, InLibrary):
                if len(scope.names[given.arg]) == 1 and any(
                    home.can_change(value) for home, value in self.values(found)
                ):
                    kept[given.arg] = found
            elif default and not self.depth and self.can_change(default):
                kept[given.arg] = MadeOnce(given.arg, self.gives_an_iterator(default))
        return kept

    def inside(self, scope, nodes):
        self.scopes.append(scope)
        for node in nodes:
            self.visit(node)
        self.scopes.pop()

    def visit_ClassDef(self, node):
        self.apply(node)
        for given in node.keywords:
            if self.depth and given.arg == "metaclass":
                self.handed_on(given.value, given.value)
            else:
                self.visit(given)
        self.inside(Scope(self.module, node.body, is_class=True), node.body)

    def comprehend(self, node):
        first, *others = node.generators
        self.visit(first.iter)
        scope = Scope(self.module, [made.target for made in node.generators])
        results = [node.key, node.value] if isinstance(node, ast.DictComp) else [node.elt]
        later = [part for made in others for part in (made.iter, *made.ifs)]
        self.inside(scope, [*first.ifs, *later, *(part for part in results if part)])

    visit_ListComp = visit_SetComp = visit_DictComp = visit_GeneratorExp = comprehend

    def visit_AnnAssign(self, node):
        if node.value:
            self.visit(node.target)
            self.visit(node.value)

    def visit_TypeAlias(self, node):
        pass

    def visit_ExceptHandler(self, node):
        caught = node.type.elts if isinstance(node.type, ast.Tuple) else [node.type]
        for kind in caught:
            if kind and not self.is_plain_class(kind):
                self.visit(kind)
        for statement in node.body:
            self.visit(statement)

    def visit_Raise(self, node):
        made = node.exc.func if isinstance(node.exc, ast.Call) else node.exc
        self.raises.append(
            {"line": node.lineno, "exception": self.exception(made), "written": written(node)}
        )
        if self.is_plain_class(made):
            if isinstance(node.exc, ast.Call):
                self.visit_arguments(node.exc)
        elif node.exc:
            self.visit(node.exc)
        if node.cause:
            self.visit(node.cause)

    def exception(self, node):
        path = dotted(node) if node else None
        match self.at(path) if path else None:
            case Outside(path):
                name = path.removeprefix("builtins.")
                return name if name == path or is_exception(name) else None
            case InLibrary(module, name, ()) if self.is_class(module, name):
                return f"{module}.{name}"
        return None


def within(path, places):
    parts = path.split(".")
    return any(".".join(parts[:end]) in places for end in range(1, len(parts) + 1))


def changed_argument(path):
    if path in CHANGES_AN_ARGUMENT:
        return CHANGES_AN_ARGUMENT[path]
    if path and path.count(".") > 1 and path.rpartition(".")[2] in CHANGES_ITS_OBJECT:
        return (0, None)
    return None


def is_exception(name):
    found = getattr(builtins, name, None)
    return isinstance(found, type) and issubclass(found, BaseException)


def is_same_every_time(path):
    home, _, name = path.partition(".")
    if home == "builtins":
        first = name.split(".")[0]
        return first in SAME_EVERY_TIME_BUILTINS or is_exception(first)
    return within(path, SAME_EVERY_TIME_MODULES)


def gives_a_generator(body):
    for node in own_nodes(body):
        if isinstance(node, (ast.Yield, ast.YieldFrom)):
            return node.lineno
        if isinstance(node, ast.Return) and isinstance(node.value, ast.GeneratorExp):
            return node.lineno
    return None


class Lister:
    def __init__(self, library):
        self.library = library
        self.entries = {}
        self.changed = {}
        self.not_listable = {}
        for module in library.modules.values():
            reader = Reader(library, module)
            for node in module.tree.body:
                reader.visit(node)
            for key, line in reader.changes.items():
                self.changed.setdefault(key, {"by": module.file, "line": line})
            self.not_listable[module.name] = [
                *((line, text) for line, text in reader.binds_names),
                *((line, written(node)) for node, line in module.not_listable),
                *((star.line, written(star.node)) for star in library.unread_stars(module)),
                *(
                    (binding.line, "def __getattr__")
                    for binding in module.bindings.get("__getattr__", [])
                ),
            ]

    def list(self):
        imported = []
        for module in self.library.modules.values():
            if module.is_public:
                for name in self.public_names(module):
                    if self.is_listed_where_it_is(module, name):
                        self.add(module.name, name, True)
                    elif self.is_imported_from_library(module, name):
                        imported.append((module.name, name))
                self.add_unlisted_rest(module)
        listed = set(self.entries)
        for key in imported:
            target = self.library.lookup(*key)
            if not isinstance(target, InLibrary) or (target.module, target.name) not in listed:
                self.add(*key, True)
        waiting = list(self.entries)
        while waiting:
            for key in self.entries[waiting.pop()]["needs"]:
                if key not in self.entries:
                    self.add(*key, False)
                    waiting.append(key)
        for name, file in self.library.without_source:
            if not any(part.startswith("_") for part in name.split(".")[:-1]):
                self.entries[name, "*"] = self.entry(
                    f"{name}.*", file, 1, "*", [{"why": "no_source", "file": file}]
                )
        ordered = sorted(
            self.entries.values(), key=lambda entry: (entry["file"], entry["line"], entry["name"])
        )
        for entry in ordered:
            needs = entry.pop("needs")
            entry["calls"] = [self.full(key) for key in needs if needs[key] or self.is_called(key)]
            entry["reads"] = [
                self.full(key) for key in needs if self.full(key) not in entry["calls"]
            ]
        return ordered

    def full(self, key):
        return self.entries[key]["name"]

    def is_called(self, key):
        module, name = key
        return any(
            binding.kind in ("function", "class")
            or isinstance(binding.value, ast.Lambda)
            or self.is_partial(self.library.modules[module], binding.value)
            for binding in self.library.modules[module].bindings.get(name, [])
        )

    def is_partial(self, module, value):
        path = dotted(value.func) if isinstance(value, ast.Call) else None
        found = Reader(self.library, module).at(path) if path else None
        return found in (Outside("functools.partial"), Outside("functools.partialmethod"))

    def public_names(self, module):
        for name in self.library.exported(module.name):
            target = self.library.attribute(InModule(module.name), name)
            if not isinstance(target, InModule) or self.library.is_from_library(target):
                yield name

    def is_listed_where_it_is(self, module, name):
        bindings = module.bindings.get(name, [])
        if module.listed is not None or any(
            binding.kind != "import" or binding.exported for binding in bindings
        ):
            return True
        target = self.library.attribute(InModule(module.name), name)
        return (module.is_package or not bindings) and self.library.is_from_library(target)

    def is_imported_from_library(self, module, name):
        return any(
            self.library.is_from_library(self.library.imported(binding))
            for binding in module.bindings.get(name, [])
        )

    def add_unlisted_rest(self, module):
        lines = sorted(set(self.not_listable[module.name]))
        if lines:
            self.entries[module.name, "*"] = self.entry(
                f"{module.name}.*",
                module.file,
                lines[0][0],
                "*",
                [
                    {"why": "binds_unread_names", "line": line, "written": text}
                    for line, text in lines
                ],
            )

    def entry(self, name, file, line, signature, reasons, needs=(), raises=(), public=True):
        return {
            "name": name,
            "public": public,
            "file": file,
            "line": line,
            "signature": signature,
            "raises": list(raises),
            "reasons": reasons,
            "needs": dict(needs),
        }

    def add(self, module_name, name, public):
        module = self.library.modules[module_name]
        bindings = module.bindings.get(name, [])
        reader = Reader(self.library, module)
        reasons = []
        for binding in bindings:
            self.read(reader, module, binding)
            for reason in self.reasons(module, binding):
                if reason not in reasons:
                    reasons.append(reason)
        here = InLibrary(module_name, name)
        target = self.library.attribute(InModule(module_name), name)
        star = None if bindings else self.library.star_giving(module, name)
        signature, line = name, module.listed_at
        if bindings:
            signature, line = self.signature(name, bindings[-1]), bindings[-1].line
        elif star:
            signature, line = written(star.node), star.line
        if len(bindings) > 1:
            lines = [binding.line for binding in bindings]
            reasons.append({"why": "bound_more_than_once", "lines": lines})
        elif isinstance(target, Unknown):
            reasons = [{"why": "not_bound", "line": line}]
        elif target != here:
            reasons = [{"why": "other_name_for", "name": self.path(target)}]
            if isinstance(target, InLibrary):
                reader.need(target, False)
        elif star:
            reasons.append({"why": "bound_only_sometimes", "line": star.only_if or star.line})
        changed = self.changed.get((module_name, name))
        if changed:
            reasons.append({"why": "changed_while_running", **changed})
        reasons.extend(
            {"why": "changes_its_default", "parameter": parameter, "line": line}
            for parameter, line in reader.changed_defaults.items()
        )
        reasons.extend(
            {"why": why, "what": what, "line": line} for why, what, line in reader.outside
        )
        reasons.extend(
            {"why": "not_understood", "line": line, "written": text}
            for line, text in reader.not_understood
        )
        key = (module_name, name)
        if not self.is_called(key):
            reader.needs.pop(key, None)
            if not reasons:
                reasons.append({"why": "not_bound", "line": line})
        self.entries[key] = self.entry(
            f"{module_name}.{name}",
            module.file,
            line,
            signature,
            reasons,
            reader.needs,
            reader.raises,
            public,
        )

    def path(self, target):
        match target:
            case InLibrary(module, name):
                return f"{module}.{name}"
            case InModule(module):
                return module
            case Outside(path):
                return path

    def read(self, reader, module, binding):
        if binding.kind in ("function", "class"):
            reader.visit(binding.node)
        elif binding.kind == "value" and not isinstance(binding.node, (ast.Global, ast.TypeAlias)):
            value = binding.value or getattr(binding.node, "value", None) or binding.node
            if isinstance(value, ast.expr):
                reader.visit(value)
            elif isinstance(value, (ast.For, ast.AsyncFor)):
                reader.visit(value.iter)
            elif isinstance(value, (ast.With, ast.AsyncWith)):
                for item in value.items:
                    reader.visit(item.context_expr)

    def reasons(self, module, binding):
        node = binding.node
        if binding.only_if:
            yield {"why": "bound_only_sometimes", "line": binding.only_if}
        if binding.kind == "class":
            yield {"why": "class"}
        if binding.kind in ("function", "class"):
            for decorator in node.decorator_list:
                yield {
                    "why": "decorated",
                    "with": written(decorator),
                    "line": decorator.lineno,
                }
        if binding.kind == "function":
            if isinstance(node, ast.AsyncFunctionDef):
                yield {"why": "coroutine"}
            line = gives_a_generator(node.body)
            if line:
                yield {"why": "generator", "line": line}
        elif isinstance(binding.value, ast.Lambda):
            body = binding.value.body
            line = body.lineno if isinstance(body, ast.GeneratorExp) else gives_a_generator([body])
            if line:
                yield {"why": "generator", "line": line}
        elif self.is_partial(module, binding.value):
            yield {"why": "partial", "written": written(binding.value)}
        elif binding.kind == "value":
            yield {"why": "value"}

    def signature(self, name, binding):
        node = binding.node
        if binding.kind == "function":
            before = "async " if isinstance(node, ast.AsyncFunctionDef) else ""
            after = f" -> {written(node.returns)}" if node.returns else ""
            return f"{before}{name}({written(node.args)}){after}"
        if binding.kind == "class":
            given = ", ".join(written(part) for part in (*node.bases, *node.keywords))
            return f"class {name}({given})" if given else f"class {name}"
        if isinstance(binding.value, ast.Lambda):
            return f"{name}({written(binding.value.args)})"
        if isinstance(node, (ast.Assign, ast.AnnAssign, ast.AugAssign, ast.TypeAlias)) or (
            binding.kind == "import"
        ):
            return written(node)
        return name


warnings.simplefilter("ignore")
json.dump(Lister(Library(sys.argv[1])).list(), sys.stdout)
