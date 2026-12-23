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
        self.bind_what_functions_import_as_globals()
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
        for name, imported in self.imported_by(node):
            if name == "*":
                self.stars.append(imported.module)
            elif imported.module == FUTURE:
                self.always.append(node)
            else:
                self.bind(name, imported)

    def imported_by(self, node):
        if isinstance(node, ast.Import):
            for alias in node.names:
                first = alias.name.partition(".")[0]
                target = alias.name if alias.asname else first
                yield alias.asname or first, Imported(alias.name, target, None)
            return
        base = node.module or ""
        if node.level:
            package = self.package.split(".")
            above = package[: len(package) - node.level + 1]
            base = ".".join([*above, *filter(None, [node.module])])
        for alias in node.names:
            yield alias.asname or alias.name, Imported(base, base, alias.name)

    def imported_inside(self, node):
        inside = {}
        for part in ast.walk(node):
            if isinstance(part, IMPORTS):
                for name, imported in self.imported_by(part):
                    inside.setdefault(name, []).append(imported)
        return inside

    def bind_what_functions_import_as_globals(self):
        shared = {
            symbol.get_name()
            for table in tables_of(self.text)
            for symbol in table.get_symbols()
            if symbol.is_imported() and symbol.is_declared_global()
        }
        for name, imports in self.imported_inside(self.tree).items():
            if name in shared:
                for imported in imports:
                    self.bind(name, imported)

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


def tables_of(text):
    waiting = [symtable.symtable(text, "library", "exec")]
    while waiting:
        table = waiting.pop()
        waiting += table.get_children()
        yield table


def names_from_outside(tables):
    return {
        symbol.get_name()
        for table in tables
        for symbol in table.get_symbols()
        if symbol.is_referenced() and (table.get_type() == "module" or symbol.is_global())
    }


def names_imported_by_classes(tables):
    return {
        symbol.get_name()
        for table in tables
        if table.get_type() == "class"
        for symbol in table.get_symbols()
        if symbol.is_imported()
    }


class Chains(ast.NodeVisitor):
    def __init__(self, node, inside):
        tables = list(tables_of(ast.unparse(node)))
        self.outside = names_from_outside(tables)
        self.names = self.outside | inside.keys()
        self.found = {(name,) for name in names_imported_by_classes(tables)}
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
        self.followed = set()
        self.waiting = []
        self.enter(module)
        if name is None:
            self.pieces.add(library[module].text)
            self.waiting += [(module, node) for node in library[module].tree.body]
            self.follow_everything_imported_by(module)
        else:
            self.take(module, name)
        while self.waiting:
            home, node = self.waiting.pop()
            if isinstance(node, IMPORTS):
                continue
            inside = library[home].imported_inside(node)
            chains = Chains(node, inside)
            for name, *attributes in chains.found:
                if name in chains.outside:
                    self.follow(home, name, attributes)
                for imported in inside.get(name, []):
                    self.follow_import(name, imported, attributes)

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
                    self.follow_bound_import(module, name, node, [])
                else:
                    self.add(module, node)

    def call(self, module, name):
        if (module, name) != self.itself:
            self.callees.add((module, name))

    def follow_everything_imported_by(self, module):
        for star in self.with_stars(module)[1:]:
            self.call(star, None)
        for name, nodes in self.library[module].bound.items():
            for node in nodes:
                if isinstance(node, Imported):
                    self.follow_bound_import(module, name, node, [])

    def with_stars(self, module):
        reached = [module]
        for importer in reached:
            stars = self.library[importer].stars
            if stars:
                self.pieces.add(f"{importer} imports everything from {', '.join(stars)}")
            for star in stars:
                if star in self.library and star not in reached:
                    reached.append(star)
                    self.enter(star)
                    if "__all__" in self.library[star].bound:
                        self.take(star, "__all__")
        return reached

    def follow(self, module, name, attributes):
        reached = self.with_stars(module)
        holders = [holder for holder in reached if name in self.library[holder].bound]
        submodules = [
            f"{package}.{name}"
            for package in reached
            if package not in holders and f"{package}.{name}" in self.library
        ]
        for holder in holders:
            self.follow_bound(holder, name, attributes)
        for submodule in submodules:
            if submodule not in holders:
                self.descend(submodule, attributes)
        return bool(holders or submodules)

    def follow_bound(self, module, name, attributes):
        if (module, name, *attributes) in self.followed:
            return
        self.followed.add((module, name, *attributes))
        if self.library[module].defines(name):
            self.call(module, name)
            return
        for node in self.library[module].bound[name]:
            if isinstance(node, Imported):
                self.follow_bound_import(module, name, node, attributes)
            else:
                self.take(module, name)

    def follow_bound_import(self, module, name, node, attributes):
        submodule = f"{module}.{name}"
        if (node.module, node.name) == (module, name) and submodule in self.library:
            self.descend(submodule, attributes)
        else:
            self.follow_import(name, node, attributes)

    def follow_import(self, name, node, attributes):
        if node.loads not in self.library:
            self.pieces.add(f"{name} is {node.name} of {node.module}")
            return
        self.enter(node.loads)
        self.descend(node.module, [*filter(None, [node.name]), *attributes])

    def descend(self, module, attributes):
        if module not in self.library:
            return
        self.enter(module)
        if not (attributes and self.follow(module, attributes[0], attributes[1:])):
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
