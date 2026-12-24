import ast
import functools
import hashlib
import importlib.machinery
import json
import platform
import re
import sys
import tokenize
import unicodedata
from pathlib import Path

FUNCTIONS = (ast.FunctionDef, ast.AsyncFunctionDef)
SUFFIXES = tuple(importlib.machinery.all_suffixes())
MAY_IMPORT_ANY_FILE = re.compile(
    r"\b(__import__|__lazy_import__|__path__|eval|exec|importlib|pkgutil|runpy|sys\.path)\b"
)
EVERY_SUBMODULE = ".*"
DOES_NOT_PARSE = (SyntaxError, ValueError, RecursionError, MemoryError)


def digest(held):
    return hashlib.sha256(held).hexdigest()


def with_packages(module):
    names = module.split(".")
    return [".".join(names[:end]) for end in range(1, len(names) + 1)]


class File:
    def __init__(self, folder, path):
        within = path.relative_to(folder)
        suffix = next(suffix for suffix in SUFFIXES if path.name.endswith(suffix))
        name = path.name.removesuffix(suffix)
        self.path = within.as_posix()
        self.digest = digest(path.read_bytes())
        self.package = list(within.parent.parts)
        self.module = ".".join([*self.package, *([] if name == "__init__" else [name])])
        self.is_python = suffix == ".py"
        self.is_hidden_by_a_package = (
            name != "__init__" and (path.parent / name / "__init__.py").exists()
        )
        self.text = ""
        self.tree = ast.Module([], [])
        self.does_not_parse = None
        if self.is_python:
            try:
                with tokenize.open(path) as file:
                    text = file.read()
                self.tree = ast.parse(text, self.path)
                self.text = text
            except DOES_NOT_PARSE as error:
                self.does_not_parse = f"{type(error).__name__}: {error}"
        self.may_import_any_file = (
            not self.is_python or MAY_IMPORT_ANY_FILE.search(self.text) is not None
        )

    def imports(self):
        for node in ast.walk(self.tree):
            if isinstance(node, ast.Import):
                yield from (alias.name for alias in node.names)
            elif isinstance(node, ast.ImportFrom):
                above = self.package[: len(self.package) - node.level + 1] if node.level else []
                base = [*above, *filter(None, [node.module])]
                yield from (".".join([*base, alias.name]) for alias in node.names)

    def functions(self):
        named = {node.name: node for node in self.tree.body if isinstance(node, FUNCTIONS)}
        return named.values()

    def source_of(self, function):
        first = min([function.lineno, *(mark.lineno for mark in function.decorator_list)])
        lines = self.text.split("\n")[first - 1 : function.end_lineno]
        return "\n".join(lines).encode()


def walked(folder, below):
    paths = []
    links_back = []
    start = folder / below
    if not start.is_dir():
        sys.exit(f"{start} is not a folder")
    entered = {start: {start.resolve()}}
    for parent, folders, names in start.walk(follow_symlinks=True):
        paths += [parent / name for name in names]
        inner = [parent / name for name in folders if name != "__pycache__"]
        links_back += [path for path in inner if path.resolve() in entered[parent]]
        new = [path for path in inner if path.resolve() not in entered[parent]]
        entered.update({path: entered[parent] | {path.resolve()} for path in new})
        folders[:] = [path.name for path in new]
    return sorted(paths), links_back


class Library:
    def __init__(self, folder, below):
        paths, links_back = walked(folder, below)
        self.files = [
            File(folder, path)
            for path in paths
            if path.name.endswith(SUFFIXES) and path.is_file()
        ]
        self.links_back = {".".join(path.relative_to(folder).parts) for path in links_back}
        self.modules = {}
        for file in self.files:
            if file.module and not file.is_hidden_by_a_package:
                self.modules.setdefault(file.module, []).append(file)

    @functools.cache
    def reached_from(self, module):
        reached = []
        seen = set()
        waiting = [module]
        while waiting:
            imported = waiting.pop()
            if imported.endswith(EVERY_SUBMODULE):
                package = imported.removesuffix("*")
                known = [*self.modules, *self.links_back]
                waiting += [name for name in known if name.startswith(package)]
            for name in with_packages(imported):
                if name in seen:
                    continue
                seen.add(name)
                if name in self.links_back:
                    return self.files
                for file in self.modules.get(name, []):
                    if file.may_import_any_file:
                        return self.files
                    reached.append(file)
                    waiting += file.imports()
        return reached

    def functions(self):
        for files in self.modules.values():
            for file in files:
                for function in file.functions():
                    yield self.described(file, function)

    def described(self, file, function):
        takes = function.args
        extra = [takes.vararg, takes.kwarg, *takes.kwonlyargs]
        return {
            "module": file.module,
            "name": function.name,
            "arguments": [
                [argument.arg, argument.annotation and ast.unparse(argument.annotation)]
                for argument in [*takes.posonlyargs, *takes.args]
            ],
            "not_by_place": [argument.arg for argument in extra if argument],
            "source": digest(file.source_of(function)),
            "files": {reached.path: reached.digest for reached in self.reached_from(file.module)},
        }


library = Library(Path(sys.argv[1]), *(sys.argv[2:] or [""]))
described = {
    "python": platform.python_version(),
    "unicode": unicodedata.unidata_version,
    "files": {file.path: file.digest for file in library.files},
    "unparsed": {
        file.path: file.does_not_parse for file in library.files if file.does_not_parse
    },
    "functions": list(library.functions()),
}
print(json.dumps(described))
