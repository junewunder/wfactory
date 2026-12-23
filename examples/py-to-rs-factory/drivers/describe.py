import ast
import hashlib
import json
import platform
import symtable
import sys
import tokenize
import unicodedata
from pathlib import Path

DEFINES = (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)
IMPORTS = (ast.Import, ast.ImportFrom)
FUTURE = "__future__"


def digest(pieces):
    return hashlib.sha256(json.dumps(sorted(pieces)).encode()).hexdigest()


class Module:
    def __init__(self, name, package, text, path):
        self.name = name
        self.package = package
        self.text = text
        self.tree = ast.parse(text, str(path))
        self.bound = {}
        self.stars = []
        self.always = []
        for node in self.tree.body:
            self.place(node)

    def place(self, node):
        if isinstance(node, DEFINES):
            self.bind(node.name, node)
        elif isinstance(node, IMPORTS):
            self.place_import(node)
        elif isinstance(node, ast.Assign) and all(isinstance(to, ast.Name) for to in node.targets):
            for target in node.targets:
                self.bind(target.id, node)
        elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
            self.bind(node.target.id, node)
        elif not (isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant)):
            self.always.append(node)
            for part in ast.walk(node):
                if isinstance(part, IMPORTS):
                    self.place_import(part)

    def place_import(self, node):
        if isinstance(node, ast.Import):
            for alias in node.names:
                first = alias.name.partition(".")[0]
                target = alias.name if alias.asname else first
                self.bind(alias.asname or first, Imported(alias.name, target, None))
            return
        base = node.module or ""
        if node.level:
            package = self.package.split(".")
            above = package[: len(package) - node.level + 1]
            base = ".".join([*above, *filter(None, [node.module])])
        for alias in node.names:
            if alias.name == "*":
                self.stars.append(base)
            elif base == FUTURE:
                self.always.append(node)
            else:
                self.bind(alias.asname or alias.name, Imported(base, base, alias.name))

    def bind(self, name, node):
        self.bound.setdefault(name, []).append(node)

    def lines_of(self, node):
        first = min([node.lineno, *(mark.lineno for mark in getattr(node, "decorator_list", []))])
        return "\n".join(self.text.split("\n")[first - 1 : node.end_lineno])

    def defines(self, name):
        return any(isinstance(node, DEFINES) for node in self.bound.get(name, []))


class Imported:
    def __init__(self, loads, module, name):
        self.loads = loads
        self.module = module
        self.name = name


def names_from_outside(node):
    names = set()
    tables = [symtable.symtable(ast.unparse(node), "library", "exec")]
    while tables:
        table = tables.pop()
        tables += table.get_children()
        at_the_top = table.get_type() == "module"
        for symbol in table.get_symbols():
            if symbol.is_referenced() and (at_the_top or symbol.is_global()):
                names.add(symbol.get_name())
    return names


class Chains(ast.NodeVisitor):
    def __init__(self, node):
        self.names = names_from_outside(node)
        self.found = set()
        self.visit(node)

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
        self.seen = set()
        self.starred = set()
        self.waiting = []
        self.enter(module)
        if name is None:
            self.pieces.add(library[module].text)
            self.waiting += [(module, node) for node in library[module].tree.body]
        else:
            self.take(module, name)
        while self.waiting:
            home, node = self.waiting.pop()
            if isinstance(node, IMPORTS):
                continue
            for name, *attributes in Chains(node).found:
                self.follow(home, name, attributes)

    def enter(self, module):
        names = module.split(".")
        for end in range(1, len(names) + 1):
            entered = ".".join(names[:end])
            if entered in self.library and entered not in self.seen:
                self.seen.add(entered)
                for node in self.library[entered].always:
                    self.add(entered, node)

    def add(self, module, node):
        self.pieces.add(self.library[module].lines_of(node))
        self.waiting.append((module, node))

    def take(self, module, name):
        if (module, name) not in self.seen:
            self.seen.add((module, name))
            self.enter(module)
            for node in self.library[module].bound[name]:
                if isinstance(node, Imported):
                    self.follow_import(name, node, [])
                else:
                    self.add(module, node)

    def call(self, module, name):
        if (module, name) != self.itself:
            self.callees.add((module, name))

    def follow(self, module, name, attributes):
        if self.library[module].defines(name):
            self.call(module, name)
            return
        bound = self.library[module].bound.get(name)
        if bound is None:
            self.follow_stars(module, name, attributes)
            return
        for node in bound:
            if isinstance(node, Imported):
                self.follow_import(name, node, attributes)
            else:
                self.take(module, name)

    def follow_stars(self, module, name, attributes):
        for star in self.library[module].stars:
            if star not in self.library:
                self.pieces.add(f"from {star} import *")
            elif (star, name) not in self.starred:
                self.starred.add((star, name))
                self.enter(star)
                self.follow(star, name, attributes)

    def follow_import(self, name, node, attributes):
        if node.loads not in self.library:
            self.pieces.add(f"{name} is {node.name} of {node.module}")
            return
        self.enter(node.loads)
        self.descend(node.module, [*filter(None, [node.name]), *attributes])

    def descend(self, module, attributes):
        if module not in self.library:
            return
        if attributes and attributes[0] in self.library[module].bound:
            self.follow(module, attributes[0], attributes[1:])
        elif attributes and f"{module}.{attributes[0]}" in self.library:
            self.descend(f"{module}.{attributes[0]}", attributes[1:])
        else:
            self.call(module, None)


def named(part):
    module, name = part
    return module if name is None else f"{module}:{name}"


class Library:
    def __init__(self, folder):
        self.modules = {}
        for path in sorted(folder.rglob("*.py")):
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
            "source": digest(self.part(*itself).pieces),
            "calls": {
                named(callee): digest(self.part(*callee).pieces)
                for callee in self.callees(itself)
            },
        }


described = {
    "python": platform.python_version(),
    "unicode": unicodedata.unidata_version,
    "functions": list(Library(Path(sys.argv[1])).functions()),
}
print(json.dumps(described))
