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
        if self.is_python:
            with tokenize.open(path) as file:
                self.text = file.read()
        self.tree = ast.parse(self.text, str(path))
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


class Library:
    def __init__(self, folder):
        self.files = [
            File(folder, path)
            for path in sorted(folder.rglob("*"))
            if path.name.endswith(SUFFIXES) and path.is_file() and "__pycache__" not in path.parts
        ]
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
                waiting += [name for name in self.modules if name.startswith(package)]
            for name in with_packages(imported):
                if name in seen:
                    continue
                seen.add(name)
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


described = {
    "python": platform.python_version(),
    "unicode": unicodedata.unidata_version,
    "functions": list(Library(Path(sys.argv[1])).functions()),
}
print(json.dumps(described))
