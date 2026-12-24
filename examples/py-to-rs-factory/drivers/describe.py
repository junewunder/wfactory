import ast
import builtins
import functools
import hashlib
import json
import platform
import symtable
import sys
import tokenize
import unicodedata
from collections import namedtuple
from pathlib import Path

FUNCTIONS = (ast.FunctionDef, ast.AsyncFunctionDef)
DEFINES = (*FUNCTIONS, ast.ClassDef)
IMPORTS = (ast.Import, ast.ImportFrom)
FUTURE = "__future__"
FINDS_BY_TEXT = {
    "__builtins__",
    "__globals__",
    "__import__",
    "__lazy_import__",
    "__lazy_modules__",
    "builtins",
    "eval",
    "exec",
    "f_globals",
    "f_locals",
    "getmodule",
    "globals",
    "importlib",
    "locals",
    "modules",
    "pkgutil",
    "runpy",
    "vars",
}
MADE_BY_THE_COMPILER = {"__conditional_annotations__"}
MADE_FROM_THE_WHOLE_FILE = {
    "__annotate__",
    "__annotations__",
    "__doc__",
    "__loader__",
    "__spec__",
}

Imported = namedtuple("Imported", ["module", "path"])
Names = namedtuple("Names", ["inside", "outside", "chains", "sets_globals"])


def digest(pieces):
    return hashlib.sha256(json.dumps(sorted(pieces)).encode()).hexdigest()


def contains(node, kinds):
    return any(isinstance(part, kinds) for part in ast.walk(node))


def acts_when_loaded(node):
    if isinstance(node, FUNCTIONS):
        return bool(node.decorator_list) or contains(node.args, ast.Call)
    if isinstance(node, ast.ClassDef):
        above = [*node.decorator_list, *node.bases, *node.keywords]
        return bool(above) or any(acts_when_loaded(part) for part in node.body)
    if isinstance(node, ast.Assign):
        names = all(isinstance(target, ast.Name) for target in node.targets)
        return not names or contains(node, ast.Call)
    if isinstance(node, ast.AnnAssign):
        return not isinstance(node.target, ast.Name) or contains(node, ast.Call)
    if isinstance(node, ast.Expr):
        return not isinstance(node.value, ast.Constant)
    return not isinstance(node, IMPORTS) or getattr(node, "module", None) == FUTURE


def imports_when_loaded(node):
    if isinstance(node, ast.ClassDef):
        return any(imports_when_loaded(part) for part in node.body)
    return not isinstance(node, FUNCTIONS) and contains(node, IMPORTS)


def loaded_by(tree, imports):
    for _, (module, path) in imports:
        yield module
        yield ".".join([module, *path])
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            yield from (alias.name for alias in node.names)


def with_packages(module):
    names = module.split(".")
    return [".".join(names[:end]) for end in range(1, len(names) + 1)]


def tables_of(node):
    waiting = [symtable.symtable(ast.unparse(node), "library", "exec")]
    while waiting:
        table = waiting.pop()
        waiting += table.get_children()
        yield table


class Module:
    def __init__(self, name, package, text, path):
        self.name = name
        self.package = package
        self.text = text
        self.lines = text.split("\n")
        self.bound = {}
        self.always = []
        self.in_order = []
        self.place = {}
        tree = ast.parse(text, str(path))
        imports = list(self.imported_in(tree))
        self.loads = set(loaded_by(tree, imports))
        self.has_star = any(name == "*" for name, _ in imports)
        self.finds_by_text = not FINDS_BY_TEXT.isdisjoint(
            [
                *(part.id for part in ast.walk(tree) if isinstance(part, ast.Name)),
                *(part.attr for part in ast.walk(tree) if isinstance(part, ast.Attribute)),
                *(name for loaded in self.loads for name in loaded.split(".")),
            ]
        )
        for node in tree.body:
            self.bind_what_is_set_by(node)
            self.place[node] = len(self.in_order)
            if acts_when_loaded(node):
                self.always.append(node)
            if acts_when_loaded(node) or imports_when_loaded(node):
                self.in_order.append(node)

    def imported_in(self, tree):
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                for alias in node.names:
                    first, *path = alias.name.split(".")
                    yield alias.asname or first, Imported(first, tuple(path if alias.asname else []))
            elif isinstance(node, ast.ImportFrom):
                base = node.module or ""
                if node.level:
                    package = self.package.split(".")
                    above = package[: len(package) - node.level + 1]
                    base = ".".join([*above, *filter(None, [node.module])])
                for alias in node.names:
                    yield alias.asname or alias.name, Imported(base, (alias.name,))

    def bind_what_is_set_by(self, node):
        imports = list(self.imported_in(node))
        for symbol in next(tables_of(node)).get_symbols():
            name = symbol.get_name()
            meanings = [node] if symbol.is_assigned() else []
            if symbol.is_imported():
                meanings += [imported for bound, imported in imports if bound == name]
            for meaning in meanings:
                known = self.bound.setdefault(name, [])
                if meaning not in known:
                    known.append(meaning)

    @functools.cache
    def names_in(self, node):
        inside = {}
        for name, imported in self.imported_in(node):
            inside.setdefault(name, set()).add(imported)
        outside = set()
        kept_by_a_class = set()
        for table in tables_of(node):
            for symbol in table.get_symbols():
                name = symbol.get_name()
                in_class = table.get_type() == "class"
                if in_class and symbol.is_imported():
                    kept_by_a_class.add((name,))
                if not symbol.is_referenced() or name in MADE_BY_THE_COMPILER:
                    continue
                if in_class and symbol.is_local():
                    if name in self.bound:
                        outside.add(name)
                elif table.get_type() == "module" or symbol.is_global():
                    outside.add(name)
        chains = Chains(node, outside | inside.keys()).found | kept_by_a_class
        return Names(inside, outside, chains, contains(node, ast.Global))

    def lines_of(self, node):
        first = min([node.lineno, *(mark.lineno for mark in getattr(node, "decorator_list", []))])
        return "\n".join(self.lines[first - 1 : node.end_lineno])


class Chains(ast.NodeVisitor):
    def __init__(self, node, names):
        self.names = names
        self.found = set()
        self.visit(node)
        self.found |= {(name,) for name in names - {chain[0] for chain in self.found}}

    def visit_Name(self, node):
        if node.id in self.names:
            self.found.add((node.id,))

    def visit_Attribute(self, node):
        attributes = []
        start = node
        while isinstance(start, ast.Attribute):
            attributes.append(start.attr)
            start = start.value
        if not isinstance(start, ast.Name):
            self.generic_visit(node)
        elif start.id in self.names:
            self.found.add((start.id, *reversed(attributes)))


class Part:
    def __init__(self, library, module, name):
        self.library = library
        self.itself = (module, name)
        self.pieces = set()
        self.callees = set()
        self.entered = set()
        self.added = set()
        self.followed = set()
        self.waiting = []
        self.enter(module)
        if name is None:
            self.take_file(module)
        else:
            self.take_definition(module, name)
        while self.waiting:
            self.follow_names_in(*self.waiting.pop())

    def take_file(self, module):
        self.pieces.add((module, "whole", self.library[module].text))
        self.names_are_plain_in(module)
        for other in self.library:
            if other in self.library[module].loads or other.startswith(f"{module}."):
                self.call_whole(other)

    def take_definition(self, module, name):
        meanings = self.library[module].bound[name]
        self.add(module, meanings[-1])
        if len(meanings) > 1:
            self.call_whole(module)

    def enter(self, module):
        loading = [module]
        while loading:
            for entered in with_packages(loading.pop()):
                if entered in self.library and entered not in self.entered:
                    self.entered.add(entered)
                    self.run_what_loading_runs(entered)
                    loading += self.library[entered].loads

    def run_what_loading_runs(self, module):
        home = self.library[module]
        in_order = "\n".join(home.lines_of(node) for node in home.in_order)
        self.pieces.add((module, "when loaded", in_order))
        self.waiting += [(module, node) for node in home.always]

    @functools.cache
    def names_are_plain_in(self, module):
        starred = [
            package
            for package in with_packages(module)
            if package in self.library and self.library[package].has_star
        ]
        by_text = self.library[module].finds_by_text
        for whole in self.library if by_text else starred:
            self.call_whole(whole)
        return not (by_text or starred)

    def add(self, module, node):
        if node not in self.added:
            self.added.add(node)
            home = self.library[module]
            self.pieces.add((module, f"after {home.place[node]}", home.lines_of(node)))
            self.waiting.append((module, node))

    def call(self, module, name):
        if (module, name) != self.itself:
            self.callees.add((module, name))

    def call_whole(self, module):
        self.call(module, None)

    def follow_names_in(self, module, node):
        home = self.library[module]
        if not self.names_are_plain_in(module):
            return
        names = home.names_in(node)
        if names.sets_globals:
            self.call_whole(module)
        for name, *attributes in names.chains:
            for imported in names.inside.get(name, []):
                self.follow_import(imported, attributes)
            if name in names.outside and (
                name in home.bound
                or name in MADE_FROM_THE_WHOLE_FILE
                or f"{module}.{name}" in self.library
                or not hasattr(builtins, name)
            ):
                self.follow(module, name, attributes)

    def follow(self, module, name, attributes):
        home = self.library[module]
        if (module, name, *attributes) in self.followed or not self.names_are_plain_in(module):
            return
        self.followed.add((module, name, *attributes))
        meanings = home.bound.get(name, [])
        submodule = f"{module}.{name}"
        if name in MADE_FROM_THE_WHOLE_FILE:
            self.call_whole(module)
        if submodule in self.library and set(meanings) <= {Imported(module, (name,))}:
            self.descend(submodule, attributes)
        elif submodule in self.library or len(meanings) != 1:
            self.call_whole(module)
        elif isinstance(meanings[0], Imported):
            self.follow_import(meanings[0], attributes)
        elif isinstance(meanings[0], DEFINES):
            self.call(module, name)
        else:
            self.add(module, meanings[0])

    def follow_import(self, imported, attributes):
        if imported.module in self.library:
            self.descend(imported.module, [*imported.path, *attributes])

    def descend(self, module, attributes):
        self.enter(module)
        if attributes:
            self.follow(module, attributes[0], attributes[1:])
        else:
            self.call_whole(module)


def named(part):
    module, name = part
    return module if name is None else f"{module}:{name}"


class Library:
    def __init__(self, folder):
        self.modules = {}
        for path in sorted(folder.rglob("*.py")):
            if (path.with_suffix("") / "__init__.py").exists():
                continue
            *packages, name = path.relative_to(folder).with_suffix("").parts
            package = ".".join(packages)
            if name != "__init__":
                name = ".".join([*packages, name])
            elif packages:
                name = package
            else:
                continue
            with tokenize.open(path) as file:
                self.modules[name] = Module(name, package, file.read(), path)
            for end in range(1, len(packages) + 1):
                above = ".".join(packages[:end])
                if not (folder.joinpath(*packages[:end]) / "__init__.py").exists():
                    self.modules[above] = Module(above, above, "", folder)
        self.parts = {}

    def part(self, module, name):
        if (module, name) not in self.parts:
            self.parts[module, name] = Part(self.modules, module, name)
        return self.parts[module, name]

    @functools.cache
    def digest_of(self, module, name):
        return digest(self.part(module, name).pieces)

    def callees(self, itself):
        reached = {itself}
        waiting = [itself]
        while waiting:
            found = self.part(*waiting.pop()).callees - reached
            reached |= found
            waiting += found
        return reached - {itself}

    def functions(self):
        for module in self.modules.values():
            for name, nodes in module.bound.items():
                if isinstance(nodes[-1], DEFINES) and not isinstance(nodes[-1], ast.ClassDef):
                    yield self.described(module.name, name, nodes[-1].args)

    def described(self, module, name, takes):
        itself = (module, name)
        extra = [takes.vararg, takes.kwarg, *takes.kwonlyargs]
        return {
            "module": module,
            "name": name,
            "arguments": [
                [argument.arg, argument.annotation and ast.unparse(argument.annotation)]
                for argument in [*takes.posonlyargs, *takes.args]
            ],
            "not_by_place": [argument.arg for argument in extra if argument],
            "source": self.digest_of(*itself),
            "calls": {
                named(callee): self.digest_of(*callee)
                for callee in self.callees(itself)
            },
        }


described = {
    "python": platform.python_version(),
    "unicode": unicodedata.unidata_version,
    "functions": list(Library(Path(sys.argv[1])).functions()),
}
print(json.dumps(described))
