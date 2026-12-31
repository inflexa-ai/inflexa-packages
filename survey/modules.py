"""modules.py <name of a distribution> <folder>: the public modules, the programs, and one script for each
docstring that has an example, with no import of the package. Writes `index.json`."""
import ast
import doctest
import json
import os
import re
import sys
from importlib import metadata

name, folder = sys.argv[1:3]
dist = metadata.distribution(name)
NO_USE = re.compile(r"(^|\.)(_[^.]*|tests?|testing|conftest|setup|doctests?|examples?|docs?|benchmarks?|vendor|third_party|test_[^.]*|[^.]*_tests?)(\.|$)")
MAX_SOURCE = 2 * 1024 * 1024
modules, sources = set(), {}
for file in dist.files or []:
    path = str(file)
    if ".." in path or ".dist-info" in path or ".data/" in path or not (path.endswith(".py") or ".so" in path):
        continue
    parts = path.split("/")
    parts[-1] = parts[-1].split(".")[0]
    if parts[-1] == "__init__":
        parts.pop()
    module = ".".join(parts)
    if module and all(p.isidentifier() for p in parts) and not NO_USE.search(module):
        modules.add(module)
        if path.endswith(".py"):
            sources[module] = str(dist.locate_file(file))
parser = doctest.DocTestParser()
examples = []
for module, path in sorted(sources.items()):
    if os.path.getsize(path) > MAX_SOURCE:
        continue
    try:
        with open(path, encoding="utf-8") as handle:
            tree = ast.parse(handle.read())
    except (OSError, SyntaxError, ValueError):
        continue
    for node in ast.walk(tree):
        if not isinstance(node, (ast.FunctionDef, ast.ClassDef, ast.Module)) or getattr(node, "name", "").startswith("_"):
            continue
        try:
            found = parser.get_examples(ast.get_docstring(node) or "")
        except ValueError:
            continue
        # An example that expects an error is no use.
        if not found or any(e.exc_msg for e in found):
            continue
        code = "".join(e.source for e in found if not e.options.get(doctest.SKIP))
        try:
            has_call = any(isinstance(n, ast.Call) for n in ast.walk(ast.parse(code)))
        except (SyntaxError, ValueError):
            continue
        if has_call:
            file = f"doc-{len(examples):04d}.py"
            with open(f"{folder}/{file}", "w") as out:
                out.write(f"# globals of: {module}\n{code}")
            examples.append([file, f"{module}.{getattr(node, 'name', '')}".rstrip(".")])
with open(f"{folder}/index.json", "w") as out:
    json.dump(dict(name=dist.metadata["Name"], version=dist.version, requires=dist.requires or [], modules=sorted(modules),
                   programs=sorted({e.name for e in dist.entry_points if e.group == "console_scripts"}), examples=examples), out)
