import ast
import builtins
import collections
import importlib.machinery
import json
import os
import sys
import warnings
from dataclasses import dataclass, field, replace

Definition = (ast.FunctionDef, ast.AsyncFunctionDef)
Comprehension = (ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp)

METHODS_THE_SAME_EVERY_TIME = set(
    "builtins.bytes.decode builtins.dict.copy builtins.dict.get builtins.dict.items "
    "builtins.dict.keys builtins.dict.pop builtins.dict.setdefault builtins.dict.update "
    "builtins.dict.values builtins.list.append builtins.list.clear builtins.list.copy "
    "builtins.list.count builtins.list.extend builtins.list.index builtins.list.insert "
    "builtins.list.pop builtins.list.remove builtins.list.reverse builtins.list.sort "
    "builtins.str.casefold builtins.str.encode builtins.str.endswith builtins.str.find "
    "builtins.str.isalnum builtins.str.isalpha builtins.str.isdigit builtins.str.isspace "
    "builtins.str.join builtins.str.lower builtins.str.lstrip builtins.str.partition "
    "builtins.str.removeprefix builtins.str.removesuffix builtins.str.replace "
    "builtins.str.rstrip builtins.str.split builtins.str.splitlines builtins.str.startswith "
    "builtins.str.strip builtins.str.upper builtins.str.zfill datetime.date.isoformat "
    "datetime.date.weekday datetime.timedelta.total_seconds re.Match.end re.Match.group "
    "re.Match.groups re.Match.start re.Pattern.findall re.Pattern.finditer "
    "re.Pattern.fullmatch re.Pattern.match re.Pattern.search re.Pattern.split re.Pattern.sub "
    "re.Pattern.subn".split()
)
THE_SAME_EVERY_TIME = METHODS_THE_SAME_EVERY_TIME | set(
    "builtins.abs builtins.all builtins.any builtins.bool builtins.bytes builtins.chr "
    "builtins.dict builtins.divmod builtins.enumerate builtins.filter builtins.float "
    "builtins.int builtins.isinstance builtins.iter builtins.len builtins.list builtins.map "
    "builtins.max builtins.min builtins.next builtins.ord builtins.pow builtins.range "
    "builtins.reversed builtins.round builtins.sorted builtins.str builtins.sum "
    "builtins.tuple builtins.zip builtins.ArithmeticError builtins.AssertionError "
    "builtins.AttributeError builtins.Exception builtins.IndexError builtins.KeyError "
    "builtins.LookupError builtins.NotImplementedError builtins.OverflowError "
    "builtins.RuntimeError builtins.StopIteration builtins.TypeError builtins.ValueError "
    "builtins.ZeroDivisionError datetime.date datetime.date.fromisoformat datetime.timedelta "
    "decimal.Decimal fractions.Fraction functools.cmp_to_key functools.partial "
    "functools.reduce itertools.chain itertools.count itertools.groupby math.ceil math.floor "
    "math.gcd math.isqrt math.sqrt math.trunc operator.itemgetter re.compile re.escape "
    "re.findall re.finditer re.fullmatch re.match re.search re.split re.sub re.subn".split()
)
KNOWN_METHODS = {path.rpartition(".")[2] for path in METHODS_THE_SAME_EVERY_TIME}
BINDS_NAMES_ANYWHERE = {"builtins.exec", "builtins.globals", "sys.modules"}
BINDS_NAMES_IN_A_MODULE = {
    f"builtins.{name}" for name in "delattr eval locals setattr vars".split()
}
CHANGES_ITS_OBJECT = set(
    "add add_note append appendleft clear difference_update discard extend extendleft insert "
    "intersection_update move_to_end pop popitem popleft remove resize reverse rotate setdefault "
    "sort subtract symmetric_difference_update take_bytes update with_traceback __delattr__ "
    "__delitem__ __iadd__ __iand__ __imul__ __init__ __ior__ __isub__ __ixor__ __next__ "
    "__setattr__ __setitem__ __setstate__".split()
)
SETS_AN_ATTRIBUTE = {
    f"builtins.{path}"
    for path in "delattr setattr object.__delattr__ object.__setattr__ type.__delattr__ "
    "type.__setattr__".split()
}
A_METHOD_SETS_AN_ATTRIBUTE = {"__delattr__", "__setattr__"}
ONLY_LOOKS_AT_A_MODULE_OR_CLASS = {
    "builtins.dir", "builtins.getattr", "builtins.hasattr", "builtins.isinstance",
    "builtins.issubclass", "contextlib.suppress", "inspect.getmembers", "typing.cast",
}
CHANGES_ITS_FIRST_ARGUMENT = {"builtins.next"} | {
    path
    for path in METHODS_THE_SAME_EVERY_TIME
    if path.rpartition(".")[2] in CHANGES_ITS_OBJECT
}
CALLS_AN_ARGUMENT = {
    **{f"builtins.{name}": (0,) for name in "filter map".split()},
    **{f"builtins.{name}": ("key",) for name in "list.sort max min sorted".split()},
    **{f"re.{name}": (1, "repl") for name in "Pattern.sub Pattern.subn sub subn".split()},
    "functools.cmp_to_key": (0, "mycmp"),
    "functools.partial": (0,),
    "functools.reduce": (0,),
    "itertools.groupby": (1, "key"),
}
A_METHOD_CALLS_AN_ARGUMENT = {"sort": ("key",), "sub": (0, "repl"), "subn": (0, "repl")}
MAKES_A_FUNCTION = {"functools.cmp_to_key", "functools.partial", "operator.itemgetter"}
USED_UP_BY_READING = {
    f"builtins.{name}" for name in "enumerate filter iter map reversed zip".split()
} | {"itertools.chain", "itertools.count", "itertools.groupby", "re.finditer"}
A_METHOD_IS_USED_UP_BY_READING = {"finditer"}
GIVES_TEXT = {"builtins.bytes", "builtins.chr", "builtins.str", "re.escape", "re.sub"}
A_METHOD_GIVES_TEXT = set(
    "casefold decode encode group isoformat join lower lstrip removeprefix removesuffix replace "
    "rstrip strip sub upper zfill".split()
)
GIVES_A_VALUE_THAT_NEVER_CHANGES = GIVES_TEXT | {
    f"builtins.{name}" for name in "abs bool float int len ord pow range round tuple".split()
} | {
    "datetime.date", "datetime.date.fromisoformat", "datetime.timedelta", "decimal.Decimal",
    "fractions.Fraction", "re.compile",
}
SET_BY_PYTHON = {"__name__", "__doc__", "__package__"}
READS_ITEMS_AND_KEEPS_NOTHING = {f"builtins.{name}" for name in "len list sorted tuple".split()}
SAYS_NOTHING_OF_HOW_A_CLASS_IS_MADE = {"__doc__", "__module__", "__qualname__", "__slots__"}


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
    is_given: bool = False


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
    named: list = field(default_factory=list)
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


def text_in(node):
    is_text = isinstance(node, ast.Constant) and isinstance(node.value, str)
    return node.value if is_text else None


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
        bindings = module.bindings.get("__all__", [])
        is_always_bound = any(not binding.only_if for binding in bindings)
        for binding in bindings:
            names = listed_names(binding.node)
            if names is None or not is_always_bound:
                module.not_listable.append((binding.node, binding.line))
            if names is not None:
                module.named.extend(name for name in names if name not in module.named)
                module.listed_at = binding.line
        if "__all__" in module.bindings and not module.not_listable:
            module.listed = module.named


def listed_names(node):
    is_whole = (
        (isinstance(node, ast.Assign) and len(node.targets) == 1)
        or isinstance(node, ast.AnnAssign)
        or (isinstance(node, ast.AugAssign) and isinstance(node.op, ast.Add))
    )
    target = getattr(node, "target", None) or getattr(node, "targets", [None])[0]
    if not is_whole or not isinstance(target, ast.Name) or target.id != "__all__":
        return None
    if not isinstance(node.value, (ast.List, ast.Tuple)):
        return None
    names = [getattr(name, "value", None) for name in node.value.elts]
    return names if all(isinstance(name, str) for name in names) else None


class Library:
    def __init__(self, root, below=""):
        self.modules = {}
        self.without_source = []
        self.following = set()
        self.changed = {}
        if os.path.exists(os.path.join(root, "__init__.py")):
            holder = os.path.normpath(os.path.join(root, os.pardir))
            sys.exit(f"it is itself a package: name the folder that holds it, {holder}")
        for directory, below, files in os.walk(os.path.join(root, below), onerror=fail_to_read):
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
        if (module.name, name) in self.changed:
            return here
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

    def names_in(self, module):
        names = list(self.modules[module].bindings)
        for star in self.modules[module].stars:
            if star.source[1] in self.modules:
                names.extend(self.exported(star.source[1]))
        return list(dict.fromkeys(names))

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
        names = [*module.named, *(name for name in module.bindings if not name.startswith("_"))]
        for star in module.stars:
            origin = star.source[1]
            if origin in self.modules and origin not in seen:
                names.extend(self.exported(origin, (*seen, name)))
        return list(dict.fromkeys(names))


def fail_to_read(error):
    sys.exit(str(error))


class Scope:
    def __init__(self, module, body, arguments=None, is_class=False, is_comprehension=False):
        self.is_class = is_class
        self.is_comprehension = is_comprehension
        self.names = {}
        self.of_module = set()
        self.first = None
        self.given = set()
        self.methods = set()
        self.defaults = {}
        if arguments:
            every = [*arguments.posonlyargs, *arguments.args, *arguments.kwonlyargs]
            self.first = every[0].arg if every else None
            for given in (*every, arguments.vararg, arguments.kwarg):
                if given:
                    self.add(given.arg, None)
                    self.given.add(given.arg)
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
        self.sets = {}
        self.not_understood = {}
        self.raises = []
        self.changes = {}
        self.changed_defaults = {}
        self.binds_names = {}
        self.exports = {}
        self.only_read = set()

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
                    is_given=name in scope.given,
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

    def rebind(self, name, node):
        for scope in self.scopes[::-1]:
            if scope.is_comprehension and name not in scope.names:
                continue
            if name in scope.of_module:
                if name == "__all__":
                    self.can_export(self.module.name, node)
                self.change(InLibrary(self.module.name, name), node.lineno)
            return

    def bind_unread(self, module, node):
        self.binds_names.setdefault((module, node.lineno, written(node)))

    def set_in_module(self, module, name, node):
        if name is None:
            self.bind_unread(module, node)
            self.change_every_name(module, node)
        elif self.library.lookup(module, name) is not None:
            self.change(InLibrary(module, name), node.lineno)
        else:
            self.bind_unread(module, node)
            if f"{module}.{name}" in self.library.modules:
                self.change_every_name(f"{module}.{name}", node)

    def change_every_name(self, module, node):
        for name in self.library.names_in(module):
            self.changes.setdefault((module, name), node.lineno)

    def set_attribute(self, owner, name, node):
        module = self.module_at(owner)
        if module:
            self.set_in_module(module, name, node)
        else:
            self.changed_through(owner, True)

    def module_at(self, node):
        if dotted(node):
            found = self.at(dotted(node))
            return found.module if isinstance(found, InModule) else None
        if not isinstance(node, ast.Subscript) or self.outside_path(node.value) != "sys.modules":
            return None
        if dotted(node.slice) == ("__name__", []):
            return self.module.name
        return text_in(node.slice) if text_in(node.slice) in self.library.modules else None

    def module_whose_names_are(self, node):
        if isinstance(node, ast.Call) and self.outside_path(node.func) == "builtins.globals":
            return self.module.name
        if isinstance(node, ast.Attribute) and node.attr == "__dict__":
            return self.module_at(node.value)
        return None

    def change_held(self, found, line):
        if isinstance(found, Local):
            found = found.default
        if isinstance(found, MadeOnce):
            self.changed_defaults.setdefault(found.parameter, line)
        elif isinstance(found, InLibrary):
            self.change(found, line)

    def unclear(self, node):
        self.not_understood.setdefault((node.lineno, written(node)))

    def can_export(self, module, node):
        self.exports.setdefault((module, node.lineno, written(node)))

    def names_all(self, node, call, found):
        root, attributes = dotted(node)
        if node in self.only_read or isinstance(found, Outside):
            return
        if isinstance(found, InLibrary) and found.name == "__all__":
            self.can_export(found.module, call or node)
        elif "__all__" in attributes:
            self.can_export(None, call or node)
        elif root == "__all__" and isinstance(found, Unknown):
            self.can_export(self.module.name, call or node)

    def refer(self, node, call=None):
        found = self.at(dotted(node))
        self.names_all(node, call, found)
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
            case Local(rest=rest, body_is_read=body_is_read):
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
            self.bind_unread(self.module.name, call or node)
        self.leave_unless_listed(path, node)

    def leave_unless_listed(self, path, node):
        if path not in THE_SAME_EVERY_TIME:
            self.not_understood.setdefault((node.lineno, path.removeprefix("builtins.")))

    def rebind_imported(self, node):
        for name, _ in imports(node, self.module):
            self.rebind(name, node)

    def visit_Import(self, node):
        self.rebind_imported(node)
        for alias in node.names:
            found = self.library.at_path(alias.name)
            if isinstance(found, Outside):
                self.leave_unless_listed(alias.name, node)
            elif isinstance(found, Unknown):
                self.unclear(node)

    def visit_ImportFrom(self, node):
        self.rebind_imported(node)
        for _, binding in imports(node, self.module):
            found = self.library.imported(binding)
            if isinstance(found, Unknown):
                self.unclear(node)
            elif binding.source[1].split(".")[0] not in self.library.tops:
                self.leave_unless_listed(".".join(binding.source[1:]), node)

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
            return path in USED_UP_BY_READING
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

    def is_plain_class(self, node, seen=()):
        path = dotted(node) if node else None
        found = self.at(path) if path else None
        if not isinstance(found, InLibrary) or found.rest or found in seen:
            return False
        home = self.library.modules[found.module]
        bindings = home.bindings.get(found.name, [])
        if len(bindings) != 1 or (found.module, found.name) in self.library.changed:
            return False
        made = bindings[0].node
        return (
            bindings[0].kind == "class"
            and not (made.decorator_list or made.keywords or getattr(made, "type_params", ()))
            and bool(made.bases)
            and all(
                Reader(self.library, home).is_plain_base(base, (*seen, found))
                for base in made.bases
            )
            and holds_only_plain_values(made.body)
        )

    def is_plain_base(self, node, seen):
        path = self.outside_path(node)
        if path:
            return path in THE_SAME_EVERY_TIME and is_exception(path.removeprefix("builtins."))
        return self.is_plain_class(node, seen)

    def is_own_method(self, node):
        root, attributes = dotted(node)
        within_class = [
            method
            for around, method in zip(self.scopes, self.scopes[1:])
            if around.is_class and method.first == root and attributes[0] in around.methods
        ]
        return bool(within_class) and len(attributes) == 1

    def method(self, name, call, receiver=None):
        if not self.is_known_method(name):
            self.unclear(call)
            if receiver and self.holds_a_value(receiver):
                self.change_held(receiver, call.lineno)
        elif name in CHANGES_ITS_OBJECT:
            self.change_held(receiver, call.lineno)

    def is_known_method(self, name):
        return name in KNOWN_METHODS and name not in self.library.methods

    def visit_Constant(self, node):
        if node.value == "__all__":
            self.can_export(None, node)

    def visit_BinOp(self, node):
        self.only_read.update((node.left, node.right))
        self.generic_visit(node)

    def visit_Starred(self, node):
        self.only_read.add(node.value)
        self.generic_visit(node)

    def visit_For(self, node):
        self.only_read.add(node.iter)
        self.generic_visit(node)

    def visit_Call(self, node):
        if self.outside_path(node.func) in READS_ITEMS_AND_KEEPS_NOTHING:
            self.only_read.update(node.args)
        self.calls(node.func, node)
        handed_on = self.called_arguments(node.func, node.args, node.keywords, node)
        for given in (*node.args, *node.keywords):
            value = given.value if isinstance(given, ast.keyword) else given
            if any(value is called for called in handed_on):
                self.handed_on(value, node)
            else:
                self.visit(value)
        self.change_arguments(node, handed_on)

    def calls(self, called, node):
        if isinstance(called, ast.Attribute) and called.attr in CHANGES_ITS_OBJECT:
            module = self.module_whose_names_are(called.value)
            if module:
                self.set_in_module(module, None, node)
        if dotted(called):
            self.refer(called, node)
        elif isinstance(called, ast.Attribute):
            self.method(called.attr, node)
            changes = called.attr in CHANGES_ITS_OBJECT or not self.is_known_method(called.attr)
            self.changed_through(called.value, changes)
            self.visit(called.value)
        elif isinstance(called, ast.Lambda):
            self.visit(called)
        else:
            self.unclear(node)
            made_by = self.outside_path(called.func) if isinstance(called, ast.Call) else None
            if made_by == "builtins.getattr":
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

    def change_arguments(self, call, handed_on):
        given = [*call.args, *(named.value for named in call.keywords)]
        path = self.outside_path(call.func)
        if path in SETS_AN_ATTRIBUTE and len(call.args) > 1:
            owner, name, *given = given
            self.set_attribute(owner, text_in(name), call)
        elif isinstance(call.func, ast.Attribute) and call.func.attr in A_METHOD_SETS_AN_ATTRIBUTE:
            self.set_attribute(call.func.value, text_in(call.args[0]) if call.args else None, call)
        if path in CHANGES_ITS_FIRST_ARGUMENT:
            for first in call.args[:1]:
                self.changed_through(first, True)
        elif (call.lineno, written(call)) in self.not_understood or any(
            map(self.names_a_change, (call.func, *given))
        ):
            kept = [value for value in given if not any(value is called for called in handed_on)]
            for node in (node for value in kept for node in ast.walk(value)):
                if dotted(node) and self.holds_a_value(self.at(dotted(node))):
                    self.changed_through(node, True)
            if path not in ONLY_LOOKS_AT_A_MODULE_OR_CLASS:
                for value in kept:
                    self.change_modules_and_classes(value, call)

    def change_modules_and_classes(self, given, call):
        if dotted(given):
            match self.at(dotted(given)):
                case InModule(module):
                    self.set_in_module(module, None, call)
                case InLibrary(module, name, rest=()) as found if self.is_class(module, name):
                    self.change_held(found, call.lineno)
        elif isinstance(given, ast.Call):
            if self.outside_path(given.func) not in ONLY_LOOKS_AT_A_MODULE_OR_CLASS:
                for value in (*given.args, *(named.value for named in given.keywords)):
                    self.change_modules_and_classes(value, call)
        else:
            for part in ast.iter_child_nodes(given):
                self.change_modules_and_classes(part, call)

    def names_a_change(self, given):
        path = self.outside_path(given)
        return bool(path) and (
            path in CHANGES_ITS_FIRST_ARGUMENT or path not in THE_SAME_EVERY_TIME
        )

    def holds_a_value(self, found):
        if isinstance(found, Local):
            return found.default is not None
        return isinstance(found, InLibrary) and any(
            not isinstance(value, ast.Lambda)
            and (home.can_change(value) or home.names_a_library_value(value))
            for home, value in self.values(found)
        )

    def names_a_library_value(self, value):
        return any(
            isinstance(node, ast.Name) and isinstance(self.at((node.id, [])), InLibrary)
            for node in ast.walk(value)
        )

    def visit_arguments(self, call):
        for given in (*call.args, *call.keywords):
            self.visit(given)

    def visit_Name(self, node):
        if isinstance(node.ctx, ast.Load):
            self.refer(node)
        else:
            self.rebind(node.id, node)

    def visit_pattern(self, node):
        for name in pattern_names(node):
            self.rebind(name, node)
        self.generic_visit(node)

    visit_MatchAs = visit_MatchStar = visit_MatchMapping = visit_pattern

    def visit_Attribute(self, node):
        stores = not isinstance(node.ctx, ast.Load)
        path = dotted(node)
        if stores and self.module_at(node.value):
            self.set_in_module(self.module_at(node.value), node.attr, node)
        if node.attr == "__all__" and (stores or not path) and node not in self.only_read:
            owner = self.at(dotted(node.value)) if path else None
            self.can_export(owner.module if isinstance(owner, InModule) else None, node)
        if stores:
            if not self.is_bound_inside(node.value):
                self.sets.setdefault((node.lineno, written(node)))
            self.changed_through(node.value, True)
            self.visit(node.value)
        elif path:
            self.refer(node)
        else:
            self.changed_through(node.value, node.attr in CHANGES_ITS_OBJECT)
            self.visit(node.value)

    def is_bound_inside(self, node):
        found = self.resolve(node.id) if isinstance(node, ast.Name) else None
        return isinstance(found, Local) and not found.is_given

    def visit_Set(self, node):
        self.unclear(node)
        self.generic_visit(node)

    def visit_SetComp(self, node):
        self.unclear(node)
        self.comprehend(node)

    def visit_Compare(self, node):
        self.visit(node.left)
        for how, other in zip(node.ops, node.comparators):
            if isinstance(how, (ast.In, ast.NotIn)):
                self.only_read.add(other)
            if isinstance(how, (ast.In, ast.NotIn)) and isinstance(other, ast.Set):
                self.generic_visit(other)
            else:
                self.visit(other)

    def visit_Subscript(self, node):
        stores = not isinstance(node.ctx, ast.Load)
        module = self.module_whose_names_are(node.value) if stores else None
        if module:
            self.set_in_module(module, text_in(node.slice), node)
        self.changed_through(node.value, stores)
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
        self.only_read.add(node.value)
        self.generic_visit(node)

    def apply(self, node):
        for applied in (*node.decorator_list, *getattr(node, "bases", ())):
            if self.depth:
                self.handed_on(applied, applied)
            else:
                self.visit(applied)

    def visit_FunctionDef(self, node):
        self.rebind(node.name, node)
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
        self.rebind(node.name, node)
        self.apply(node)
        for given in node.keywords:
            if self.depth and given.arg == "metaclass":
                self.handed_on(given.value, given.value)
            else:
                self.visit(given)
        self.inside(Scope(self.module, node.body, is_class=True), node.body)

    def comprehend(self, node):
        first, *others = node.generators
        self.only_read.update(made.iter for made in node.generators)
        self.visit(first.iter)
        targets = [made.target for made in node.generators]
        scope = Scope(self.module, targets, is_comprehension=True)
        results = [node.key, node.value] if isinstance(node, ast.DictComp) else [node.elt]
        later = [part for made in others for part in (made.iter, made.target, *made.ifs)]
        self.inside(scope, [first.target, *first.ifs, *later, *(part for part in results if part)])

    visit_ListComp = visit_DictComp = visit_GeneratorExp = comprehend

    def visit_AnnAssign(self, node):
        if node.value:
            self.visit(node.target)
            self.visit(node.value)
        elif not isinstance(node.target, ast.Name):
            self.generic_visit(node.target)

    def visit_TypeAlias(self, node):
        self.rebind(node.name.id, node)

    def visit_ExceptHandler(self, node):
        if node.name:
            self.rebind(node.name, node)
        caught = node.type.elts if isinstance(node.type, ast.Tuple) else [node.type]
        for kind in caught:
            if kind and not self.is_plain_class(kind):
                self.visit(kind)
        for statement in node.body:
            self.visit(statement)

    def visit_Raise(self, node):
        made = node.exc.func if isinstance(node.exc, ast.Call) else node.exc
        self.raises.append(
            {
                "line": node.lineno,
                "column": node.col_offset,
                "exception": self.exception(made),
                "written": written(node),
            }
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


def is_exception(name):
    found = getattr(builtins, name, None)
    return isinstance(found, type) and issubclass(found, BaseException)


def holds_only_plain_values(body):
    for node in body:
        if isinstance(node, ast.Assign):
            targets = node.targets
        elif isinstance(node, ast.AnnAssign):
            targets = [node.target]
        elif isinstance(node, ast.Pass) or (
            isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant)
        ):
            continue
        else:
            return False
        for target in targets:
            if not isinstance(target, ast.Name) or (
                target.id.startswith("__")
                and target.id not in SAYS_NOTHING_OF_HOW_A_CLASS_IS_MADE
            ):
                return False
        if node.value and any(
            isinstance(inner, (ast.Call, ast.NamedExpr)) for inner in ast.walk(node.value)
        ):
            return False
    return True


def gives_a_generator(body):
    for node in own_nodes(body):
        if isinstance(node, (ast.Yield, ast.YieldFrom)):
            return node.lineno
        if isinstance(node, ast.Return) and isinstance(node.value, ast.GeneratorExp):
            return node.lineno
    return None


def star_of(module, star):
    return module.file, star.line, written(star.node)


class Lister:
    def __init__(self, library):
        self.library = library
        self.entries = {}
        readers = self.read_every_module()
        while self.stop_trusting_lists_that_change(readers):
            readers = self.read_every_module()
        self.public = [
            (module, name, self.is_listed_where_it_is(module, name))
            for module in library.modules.values()
            if module.is_public
            for name in self.public_names(module)
        ]
        self.changed = library.changed
        self.not_listable = {}
        bound_by = [
            (bound, library.modules[name].file, line, text)
            for name, reader in readers.items()
            for bound, line, text in reader.binds_names
        ]
        for name, reader in readers.items():
            module = library.modules[name]
            for key, line in reader.changes.items():
                self.changed.setdefault(key, {"by": module.file, "line": line})
            self.not_listable[name] = [
                *self.exported_by[name],
                *((by, line, text) for bound, by, line, text in bound_by if bound == name),
                *((module.file, line, written(node)) for node, line in module.not_listable),
                *(star_of(module, star) for star in library.unread_stars(module)),
                *(
                    (module.file, binding.line, "def __getattr__")
                    for binding in module.bindings.get("__getattr__", [])
                ),
            ]
        self.pass_on_through_stars()

    def read_every_module(self):
        readers = {}
        for module in self.library.modules.values():
            readers[module.name] = Reader(self.library, module)
            for node in module.tree.body:
                readers[module.name].visit(node)
        return readers

    def stop_trusting_lists_that_change(self, readers):
        modules = self.library.modules
        self.exported_by = {name: [] for name in modules}
        for name, reader in readers.items():
            for changed, line, text in reader.exports:
                for each in [changed] if changed else modules:
                    if modules[each].file:
                        self.exported_by[each].append((modules[name].file, line, text))
        trusted = [
            modules[name]
            for name, by in self.exported_by.items()
            if by and modules[name].listed is not None
        ]
        for module in trusted:
            module.listed = None
        return bool(trusted)

    def pass_on_through_stars(self):
        is_settled = False
        while not is_settled:
            is_settled = True
            for module in self.library.modules.values():
                lines = self.not_listable[module.name]
                for star in module.stars:
                    here = star_of(module, star)
                    if self.not_listable.get(star.source[1]) and here not in lines:
                        lines.append(here)
                        is_settled = False

    def list(self):
        imported = []
        for module, name, is_listed_where_it_is in self.public:
            if is_listed_where_it_is:
                self.add(module.name, name, True)
            elif self.is_imported_from_library(module, name):
                imported.append((module.name, name))
        for module in self.library.modules.values():
            if module.is_public:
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
        if name in module.named or any(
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
        longest = {}
        for by, line, text in sorted(self.not_listable[module.name], key=lambda each: len(each[2])):
            longest[by, line] = text
        lines = sorted((by, line, text) for (by, line), text in longest.items())
        if lines:
            self.entries[module.name, "*"] = self.entry(
                f"{module.name}.*",
                module.file or lines[0][0],
                min((line for by, line, _ in lines if by == module.file), default=1),
                "*",
                [
                    {"why": "binds_unread_names", "by": by, "line": line, "written": text}
                    for by, line, text in lines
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
        elif star and (star.only_if or (module_name, name) not in self.changed):
            reasons.append({"why": "bound_only_sometimes", "line": star.only_if or star.line})
        changed = self.changed.get((module_name, name))
        if changed:
            reasons.append({"why": "changed_while_running", **changed})
        reasons.extend(
            {"why": "changes_its_default", "parameter": parameter, "line": line}
            for parameter, line in reader.changed_defaults.items()
        )
        reasons.extend(
            {"why": "sets_an_attribute", "written": text, "line": line}
            for line, text in reader.sets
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
json.dump(Lister(Library(*sys.argv[1:])).list(), sys.stdout)
