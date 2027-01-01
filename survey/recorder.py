"""recorder.py <script> | --import <module>: runs it, and writes the facts of the error that ends it into
${SURVEY_FACTS}. The first line of a script can be `# globals of: <module>`, as doctest runs an example."""
import json
import os
import re
import sys
import traceback

NOT_RUNNABLE = 90
SCRIPT = "<script>"


def dist_of(tops):
    from importlib.metadata import packages_distributions
    of = packages_distributions()
    return {top: "python" if top in sys.stdlib_module_names else of.get(top, [top])[0] for top in tops if top}


def facts_of(error):
    root = error
    while root.__cause__ or (root.__context__ and not root.__suppress_context__):
        root = root.__cause__ or root.__context__
    # An `except ImportError` that gives another error on has the useful sentence in the outer one.
    if not isinstance(root, (ImportError, AttributeError, TypeError, OSError, MemoryError)):
        root = error
    frames = []
    for frame, _ in traceback.walk_tb(root.__traceback__):
        module = frame.f_globals.get("__name__") or ""
        if frame.f_code.co_filename == __file__ or module.startswith("importlib"):
            continue
        module = SCRIPT if frame.f_code.co_filename == SCRIPT else module
        frames.append(dict(module=module, function=frame.f_code.co_name))
    message = str(root)
    facts = dict(type=type(root).__name__, message=message, outer=f"{type(error).__name__}: {error}", name=getattr(root, "name", None), frames=frames)
    tops = {f["module"].split(".")[0] for f in frames if f["module"] != SCRIPT}
    tops |= {m.split(".")[0] for m in re.findall(r"(?:from|module|named) '([\w.]+)'", message)} | {m.split(".")[0] for m in re.findall(r"partially initialized module '([\w.]+)'", message)}
    if isinstance(root, AttributeError) and getattr(root, "obj", None) is not None:
        kind = root.obj if isinstance(root.obj, type) else type(root.obj)
        facts.update(object_type=f"{kind.__module__.split('.')[0]}.{kind.__qualname__}", object_top=kind.__module__.split(".")[0])
        tops.add(facts["object_top"])
    if isinstance(root, ModuleNotFoundError) and root.name:
        top = root.name.split(".")[0]
        facts["top_exists"] = top in sys.modules and "." in root.name
    facts["dists"] = dist_of(tops)
    return facts


def main():
    if sys.argv[1] == "--import":
        __import__(sys.argv[2])
        return
    with open(sys.argv[1]) as handle:
        code = handle.read()
    space = {"__name__": "__main__"}
    if found := re.match(r"# globals of: (\S+)\n", code):
        __import__(found[1])
        space = dict(vars(sys.modules[found[1]])) | {"__name__": "__main__"}
    sys.argv = [SCRIPT]
    exec(compile(code, SCRIPT, "exec"), space)


if __name__ == "__main__":
    sys.path[0] = os.getcwd()
    # `main` gives the script its own `sys.argv`.
    is_import, is_example = sys.argv[1] == "--import", "/doc-" in sys.argv[1]
    try:
        main()
    except SystemExit as stop:
        # A module that is a script ends the import. It loads, and it is no use.
        sys.exit(NOT_RUNNABLE if is_import else stop.code)
    except BaseException as error:
        traceback.print_exc()
        facts = facts_of(error)
        with open(os.environ["SURVEY_FACTS"], "w") as out:
            json.dump(facts, out)
        # A docstring often names data and files that only its text has.
        in_script = not facts["frames"] or facts["frames"][-1]["module"] == SCRIPT
        sys.stdout.flush()
        if is_example and (facts["type"] in ("NameError", "FileNotFoundError") or in_script and (facts["type"] in ("SyntaxError", "IndentationError") or facts["type"] == "AttributeError" and str(error).startswith("module "))):
            os._exit(NOT_RUNNABLE)
        # A library of C beside the modules is no module.
        if is_import and "does not define module export function" in str(error):
            os._exit(NOT_RUNNABLE)
        sys.stderr.flush()
        os._exit(1)
