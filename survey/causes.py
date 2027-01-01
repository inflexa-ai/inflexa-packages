"""From the recorded facts of a failure to its cause. Pure functions, and the only place that names a cause.

A cause is a dict: stage, kind, object, key, sentence, package, function, function_package, version, by.
`key` groups the failures, and it never contains the tested package. A failure that no rule knows has the key
`unknown` and its text. `by` tells who knew it: the result of the product, or only this file.
"""
import re

ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
Q = r"['\"`‘’“”]"
NAME = r"[A-Za-z][A-Za-z0-9._]*"
NETWORK = re.compile(
    r"could not resolve host|couldn'?t resolve host|name or service not known|temporary failure in name resolution|"
    r"network is unreachable|couldn'?t connect to server|failed to connect to|could not connect to server|connection refused|max retries exceeded|"
    r"nameresolutionerror|gaierror|nodename nor servname|cannot open url|no internet|internet connection|"
    r"timeout was reached|urlopen error|failed to establish a new connection|network error for|cannot open the connection to .?https?:|failed to download .?(?:https?|ftp):|failed to perform http request", re.I)
NO_PYTHON_IN_R = re.compile(r"Installation of Python not found|Unable to find conda binary|uv bootstrap failed|astral\.sh/uv/install")
NO_CODE = re.compile(r"^unexpected (?:symbol|input|string constant|numeric constant|assignment|end of input|'[^']+')|is an unrecognized escape in character string")
OWN_CONDA = re.compile(r"/Miniconda3-|Unable to find a conda binary")
HOST = re.compile(r"(?:https?|ftp)://([A-Za-z0-9.-]+)|resolve host(?:name)?:? \[?([A-Za-z0-9.-]+)|host='([^']+)'")
LANGUAGES = {"Java", "Python", "Perl", "Julia", "Conda", "conda", "Miniconda", "miniconda"}
# A name of a column is an attribute of these too, thus only the names that pandas removed are sure.
PANDAS = {"DataFrame", "Series"}
REMOVED_OF_PYTHON = {"asynchat", "asyncore", "distutils", "imp", "smtpd"}
REMOVED_OF_PANDAS = {"append", "iteritems", "ix", "as_matrix", "mad", "lookup", "applymap", "get_value", "set_value", "swaplevels", "to_msgpack", "is_monotonic", "slice_shift", "tshift"}
# The name of a module that differs from the name of its distribution.
DISTRIBUTIONS = {"cv2": ("opencv-python", "opencv-python-headless", "opencv-contrib-python"), "sklearn": ("scikit-learn",), "skimage": ("scikit-image",),
                 "pil": ("pillow",), "yaml": ("pyyaml",), "bio": ("biopython",), "bs4": ("beautifulsoup4",), "igraph": ("python-igraph",),
                 "tables": ("pytables",), "umap": ("umap-learn",), "louvain": ("louvain-igraph",), "attr": ("attrs",), "dateutil": ("python-dateutil",), "git": ("gitpython",)}
INTERACTIVE = {"runApp", "shinyApp", "runGadget", "readline", "menu", "browseURL", "open3d"}
OF_R = {"base", "stats", "utils", "methods", "graphics", "grDevices", "grid", "tools", "parallel", "stats4", "splines", "compiler"}
SIGNALS = {4: "SIGILL", 6: "SIGABRT", 7: "SIGBUS", 8: "SIGFPE", 9: "SIGKILL", 11: "SIGSEGV"}
# A function of this list only gives an error on, thus the frame before it is the one that refuses.
GIVES_ON = {"base": {"stop", ".handleSimpleError", ".Defunct", ".signalSimpleWarning", "signalCondition", "stopifnot", "match.arg",
                     "abort", "warning", "h", "match.fun", "signal"},
            "data.table": {"stopf", "raise_condition"},
            "rlang": None, "cli": None, "lifecycle": None, "vctrs": {"stop_vctrs", "stop_incompatible", "vec_abort"},
            "methods": {"validObject", "initialize", "new", ".local"}, "checkmate": None, "assertthat": None,
            "SeuratObject": {".Deprecate"}}


def one_line(text, limit=300):
    line = " ".join(ANSI.sub("", str(text or "")).split())
    return line if len(line) <= limit else line[:limit - 1] + "…"


def plain(message, limit=90):
    """The message without what changes from run to run: numbers, paths, and addresses."""
    text = re.sub(r"0x[0-9a-f]+", "#", one_line(message, 1000))
    text = re.sub(r"(?:/[\w.+-]+){2,}/?", "<path>", text)
    text = re.sub(r"\d+(?:\.\d+)*(?:e[+-]?\d+)?", "#", text)
    return text[:limit]


def cause(kind, what=None, sentence="", **more):
    return dict(kind=kind, object=what, key=f"{kind}: {what}" if what else kind, sentence=one_line(sentence)) | more


def host_of(text):
    found = HOST.search(text or "")
    return next((g for g in found.groups() if g), None) if found else None


# ---- R

def r_facts_of_text(text):
    """The same facts as `use.R` records, for a log that has no recorder: a build, or a check of the product."""
    lines = ANSI.sub("", text).splitlines()
    starts = [i for i, line in enumerate(lines) if re.match(r"\s*(?:Error in |Error:|Error |! )", line) and not re.match(r"\s*Error:\s+(?:×|unable to load R code in package)", line)]
    ends = re.compile(r"\s*(?:Calls:|Execution halted|Backtrace:|ERROR:|In addition:|\* removing)")
    if not starts:
        return None
    # The last error of R stops it. A line `! ` belongs to the line `Error` before it.
    at = next((i for i in reversed(starts) if not lines[i].lstrip().startswith("! ")), starts[-1])
    block = []
    for line in lines[at:at + 12]:
        if ends.match(line):
            break
        block.append(line)
    whole = "\n".join(block)
    call, message = None, re.sub(r"^\s*(?:Error(?: in)?:?|!)\s*", "", whole)
    if found := re.match(r"\s*Error in (.+?) ?:(?: |\n|$)(.*)", whole, re.S):
        call, message = found[1], found[2]
    frames = [dict(package=m[1], function=m[2]) for line in lines[at:]
              if (m := re.match(rf"\s*\d+\. [^A-Za-z]*({NAME}):::?([^\s(]+)\(", line))]
    calls = next((line for line in lines[at:at + 14] if line.startswith("Calls:")), "")
    return dict(message=re.sub(r"\n\s*!\s*|^\s*!\s*", " ", message).strip(), call=call, frames=frames, calls=calls, classes=[])


def r_raiser(frames):
    """(the function that refuses, the one that calls it) from the call stack, or (None, None)."""
    def gives_on(frame):
        names = GIVES_ON.get(frame.get("package"), set())
        return names is None or frame["function"] in names
    first = next((i for i, frame in enumerate(frames) if frame.get("package") and gives_on(frame)), len(frames))
    before = [f for f in frames[:first] if f.get("package")]
    if not before:
        return None, None
    def group(frame):
        return "R" if frame["package"] in OF_R else frame["package"]
    i = len(before) - 1
    while i > 0 and group(before[i - 1]) == group(before[-1]):
        i -= 1
    return before[i], (before[i - 1] if i else None)


def of_function(package, function, version=None):
    return dict(function=function, function_package=package, version=version)


def r_cause(facts, tested, version_of):
    message = one_line(facts.get("root") or facts.get("message"), 2000)
    versions = {f["package"]: f["version"] for f in facts.get("frames", []) if f.get("package") and f.get("version")}

    def version(package):
        return versions.get(package) or version_of(package)

    raiser, caller = r_raiser(facts.get("frames", []))
    if found := re.search(rf"{Q}([\w.-]+){Q}.*reticulate::(?:conda_install|py_install)", message):
        return cause("absent-python-module", found[1], message)
    if found := re.search(r"Failed to install the package\(s\): (\S+?)\.?(?:,\S*|\s|$)", message):
        return cause("absent-package", found[1].split("/")[-1], message)
    found = re.search(rf"there is no package called {Q}({NAME}){Q}", message) \
        or re.search(rf"[Pp]ackages? {Q}({NAME}){Q},? (?:is |are |must be |needs to be )?(?:required|needed|not installed|not available|not found|installed)", message) \
        or re.search(rf"{Q}({NAME}){Q} (?:package )?(?:is required|is needed|needed for|required for|must be installed|is not installed|needs to be installed)", message) \
        or re.search(rf"[Pp]lease install (?:the )?(?:R )?(?:package )?{Q}?(?!manually|(?:it|them|this)\b)({NAME}){Q}?", message) \
        or re.search(rf"\b({NAME}) package is (?:needed|required)", message) \
        or re.search(rf"install\.packages\({Q}({NAME}){Q}\)", message)
    if found:
        name = found[1].rstrip(".")
        return cause("absent-program" if name in LANGUAGES else "absent-package", name, message)
    if found := re.search(rf"{Q}([^'’]+){Q} is not an exported object from {Q}namespace:({NAME}){Q}", message) \
            or re.search(rf"object {Q}([^'’]+){Q} is not exported by {Q}namespace:({NAME}){Q}", message):
        return cause("removed", f"{found[2]}::{found[1]}", message, **of_function(found[2], found[1], version(found[2])))
    if found := re.search(r"The `([^`]+)` argument of `(?:([\w.]+)::)?([^`(]+)\(?\)?` was deprecated in ([\w.]+) \S+ and is now\s+defunct", message):
        package = found[4]
        return cause("removed", f"{package}::{found[3]}({found[1].split(' ')[0]})", message, **of_function(package, found[3], version(package)))
    if found := re.search(r"`(?:([\w.]+)::)?([^`]+?)(?:\(\))?` was deprecated in ([\w.]+) \S+ and is now\s+defunct", message):
        return cause("removed", f"{found[3]}::{found[2]}", message, **of_function(found[3], found[2], version(found[3])))
    if found := re.search(rf"{Q}([^'’]+){Q} is defunct", message):
        package = raiser and raiser["package"]
        name = found[1].split("::")[-1]
        return cause("removed", f"{package or '?'}::{name}", message, **of_function(package, name, package and version(package)))
    if found := re.search(r"unused arguments? \((.*)\)", message):
        name = (facts.get("call") or "?").split("(")[0]
        package = facts.get("call_package") or (name.split(":")[0] if "::" in name else None)
        name = name.split(":")[-1]
        if package == tested:
            return cause("own-example", None, f"it calls its own function `{name}` with an argument that it does not have: {message}")
        arguments = ", ".join(re.findall(r"(?:^|, )([\w.]+) = ", found[1])) or "one more"
        return cause("removed", f"{package or '?'}::{name}({arguments})", message, **of_function(package, name, package and version(package)))
    if "namespaceImportFrom" in (facts.get("calls") or "") or any(f["function"] == "namespaceImportFrom" for f in facts.get("frames", [])):
        if found := re.search(rf"object {Q}([^'’]+){Q} not found", message):
            return cause("removed", f"?::{found[1]}", f"it imports `{found[1]}`, and the package that had it does not have it now: {message}", **of_function(None, found[1]))
    if found := re.search(rf"object {Q}([^'’]+){Q} not found", message):
        return cause("absent-object", found[1], message)
    if found := re.search(rf"could not find function {Q}([^'\"’”]+){Q}", message):
        return cause("absent-function", found[1], message, **of_function(None, found[1]))
    # R 4.2 and 4.3 made these an error. A matrix has two classes since R 4.0, thus `class(x) == "..."` gives two values.
    if re.search(r"the condition has length > 1|^'length = \d+' in coercion to 'logical\(1\)'", message):
        return cause("removed", "R::if (a condition with more than one value)", f"{facts.get('call') or ''}: {message}", **of_function("R", "if", version("r-base") or version("base")))
    if NO_CODE.search(message):
        return cause("own-example", None, f"its text is no code of R: {message}")
    if OWN_CONDA.search(message):
        return cause("absent-program", "conda", message)
    if found := re.search(rf"no slot of name {Q}([^'\"]+){Q} for this object of class {Q}([^'\"]+){Q}", message):
        return cause("absent-slot", f"{found[2]}@{found[1]}", message)
    if found := re.search(rf"{Q}([^'\"]+){Q} is not a slot in class {Q}([^'\"]+){Q}", message):
        return cause("absent-slot", f"{found[2]}@{found[1]}", message)
    if NO_PYTHON_IN_R.search(message):
        return cause("no-python-in-r", None, message)
    if NETWORK.search(message) or re.search(r"download", message, re.I) and NETWORK.search(facts.get("out") or ""):
        return cause("network", None, message, host=host_of(message) or host_of(facts.get("out")))
    if re.search(r"cannot allocate (?:vector|memory)|std::bad_alloc", message, re.I):
        return cause("memory", None, message)
    if found := next((f["function"] for f in facts.get("frames", []) if f["function"] in INTERACTIVE), None):
        return cause("interactive", None, f"{found}() waits for a person or a screen: {message}")
    if found := re.search(rf"(?:command|program|executable) {Q}?([\w.+-]+){Q}? (?:was )?not found|{Q}([\w.+-]+){Q} (?:is )?not found (?:in|on) (?:the |your )?(?:PATH|system)|error in running command", message):
        return cause("absent-program", found[1] or found[2], message)
    if re.search(r"unable to start (?:device|data viewer)|unable to open connection to X11|cannot open display|DISPLAY", message):
        return cause("no-display", None, message)
    if re.search(r"read-only file system|permission denied|cannot (?:create|write) (?:dir|file)", message, re.I):
        return cause("read-only", None, message)
    if found := re.search(rf"No module named {Q}([\w.]+){Q}|Python module ([\w.]+) was not found", message):
        return cause("absent-python-module", (found[1] or found[2]).split(".")[0], message)
    if found := re.search(rf"unable to load shared object .*?: ?([\w.+-]+\.so[\w.]*): cannot open", message):
        return cause("absent-library", found[1], message)
    if raiser is None and facts.get("call") and not facts.get("frames"):
        # A log with no recorder. R names a function of itself in `Calls:`, thus only those are sure.
        name = facts["call"].split("(")[0]
        if name in R_ITSELF:
            raiser = dict(package="base", function=name)
    if found := re.search(rf"no applicable method for {Q}([^'\"]+){Q} applied to an object of class {Q}(.+?){Q}(?:$|\s)", message):
        return cause("refused", f"no method `{found[1]}` for {found[2]}", message)
    if raiser and raiser["package"] != tested:
        package, function = raiser["package"], raiser["function"]
        by = f"{caller['package']}::{caller['function']}" if caller else "the script"
        return cause("refused", f"{package}::{function}: {plain(message)}", f"{package}::{function}() refuses the call of {by}: {message}",
                     **of_function(package, function, version(package)))
    return None


R_ITSELF = {"options", "get", "match.arg", "if", "while", "array", "matrix", "vapply", "strsplit", "regmatches", "readRDS", "load"}


# ---- Python

def py_facts_of_text(text):
    text = ANSI.sub("", text)
    found = [m for m in re.finditer(r"^((?:[A-Za-z_][\w.]*)?(?:Error|Exception|Exit|Interrupt|Warning|NotFound)\w*)(?:: (.*))?$", text, re.M)]
    if not found:
        return None
    return dict(type=found[-1][1].split(".")[-1], message=found[-1][2] or "", frames=[])


def py_raiser(frames, dist):
    """The first function of the package that raises, and the last frame of another package before it."""
    i = len(frames) - 1
    while i > 0 and dist(frames[i - 1]["module"]) == dist(frames[-1]["module"]):
        i -= 1
    return (frames[i], frames[i - 1] if i else None) if frames else (None, None)


def py_cause(facts, tested, version_of):
    """`facts`: type, message, name, frames [{module, function}], object_type and object_top of an AttributeError,
    and dists {top module: distribution}. `tested` is the name of a distribution."""
    kind, message = facts["type"], one_line(facts.get("message"), 2000)
    text = f"{kind}: {message}"
    tested = normal(tested)

    def dist(module):
        top = module.split(".")[0]
        return normal(facts.get("dists", {}).get(top, top))

    def removed(module, what, name):
        return cause("removed", what, text, **of_function(dist(module), name, version_of(dist(module))))

    if found := re.search(r"No module named '?([\w.]+)", message):
        top = found[1].split(".")[0]
        if "." in found[1] and dist(top) == tested:
            return cause("own-module", found[1], text)
        if facts.get("top_exists") or top in REMOVED_OF_PYTHON:
            return removed(top, found[1], found[1])
        return cause("absent-package", top, text)
    if found := re.search(r"cannot import name '(\w+)' from (?:partially initialized module )?'([\w.]+)'", message):
        if dist(found[2]) != tested:
            return removed(found[2], f"{found[2]}.{found[1]}", found[1])
        return cause("own-module", f"{found[2]}.{found[1]}", text)
    if found := re.search(r"([\w.+-]+\.so[\w.]*): cannot open shared object file", message):
        return cause("absent-library", found[1], text)
    if found := re.search(r"undefined symbol: (\w+)", message):
        return cause("other-abi", found[1], text)
    if found := re.search(r"module '([\w.]+)' has no attribute '(\w+)'", message):
        if dist(found[1]) != tested:
            return removed(found[1], f"{found[1]}.{found[2]}", found[2])
    if kind == "AttributeError" and facts.get("object_top") and dist(facts["object_top"]) not in (tested, "python", "builtins", "--main--"):
        if facts["object_type"].split(".")[-1] not in PANDAS or facts.get("name") not in REMOVED_OF_PANDAS:
            return cause("refused", f"{facts['object_type']}: {plain(message)}", text)
        return removed(facts["object_top"], f"{facts['object_type']}.{facts.get('name')}", facts.get("name"))
    if found := re.search(r"([\w.]+)\(\) got an unexpected keyword argument '(\w+)'", message):
        # An example calls the functions of its own package, and nothing tells which package has this one.
        if (facts.get("frames") or [{}])[-1].get("module") == "<script>":
            return cause("refused", f"{found[1]}({found[2]})", text, **of_function(None, found[1]))
        return cause("removed", f"{found[1]}({found[2]})", text, **of_function(None, found[1]))
    if NETWORK.search(text) or kind in ("gaierror", "ConnectionError", "URLError", "ConnectError"):
        return cause("network", None, text, host=host_of(text) or host_of(facts.get("out")))
    if found := re.search(r"(?:pip|conda|uv pip) install (?:-\S+ )*[\"'`]?([\w.-]+)(\[[\w,.-]+\])?|[Pp]lease install ['\"`]([\w.-]+)['\"`]", message):
        if found[2] and normal(found[1]) == tested:
            return cause("optional-package", found[1] + found[2], text)
        return cause("absent-package", found[1] or found[3], text)
    if found := re.search(r"^['\"`]?([\w.-]+)['\"`]? (?:package |module )?(?:is )?not installed", message):
        return cause("absent-package", found[1], text)
    if kind == "MemoryError":
        return cause("memory", None, text)
    if re.search(r"read-only file system|permission denied", text, re.I):
        return cause("read-only", None, text)
    if re.search(r"cannot connect to (?:the )?(?:X server|display)|no display|DISPLAY", message, re.I):
        return cause("no-display", None, text)
    raiser, caller = py_raiser(facts.get("frames") or [], dist)
    if raiser and raiser["module"] != "<script>" and dist(raiser["module"]) != tested:
        what = f"{raiser['module'].split('.')[0]}.{raiser['function']}"
        by = f"{caller['module']}.{caller['function']}" if caller else "the script"
        return cause("refused", f"{what}: {kind}: {plain(message)}", f"{what}() refuses the call of {by}: {text}",
                     **of_function(dist(raiser["module"]), raiser["function"], version_of(dist(raiser["module"]))))
    return None


def normal(name):
    return re.sub(r"[-_.]+", "-", str(name)).lower()


# ---- A program

def program_cause(out, tested, version_of):
    out = ANSI.sub("", out)
    of_tools = re.search(r"^interpreter: #! ?/opt/tools/", out, re.M)
    if found := re.search(r"error while loading shared libraries: ([\w.+-]+)", out):
        return cause("absent-library", found[1], found[0])
    # The second text is of OrbStack, which tries to emulate the program.
    if found := re.search(r"Exec format error|Dynamic loader not found: \S+", out):
        return cause("other-machine", None, found[0])
    # A script of a conda package names its files as `$CONDA_PREFIX/...`, and the variable is empty.
    if found := re.search(r"(?:can't open file|cannot open|cannot access) '?/(?:bin|share|libexec)/\S+", out):
        return cause("no-conda-prefix", None, found[0])
    if found := re.search(r"Can't locate (\S+?)\.pm in @INC", out):
        if "/opt/env/lib/perl5" in out and "/opt/tools/lib/perl5" not in out and " at /opt/tools/" in out:
            return cause("other-perl", None, f"a script of the tools environment runs with the Perl of `default`: {found[0]}")
        return cause("absent-perl-module", found[1].replace("/", "::"), found[0])
    if found := re.search(r"failed to run command .+?: No such file or directory\ninterpreter: #! ?(.+)", out):
        return cause("absent-interpreter", found[1].strip(), found[0])
    if found := re.search(r"(?:env: |exec: |bash: |sh: |line \d+: )[‘']?([\w./+-]+)[’']?: (?:command not found|No such file or directory|not found)", out):
        return cause("absent-program", found[1].rsplit("/", 1)[-1], found[0])
    if found := re.search(r"UnsupportedClassVersionError.*|Unable to locate a Java Runtime.*|UnsatisfiedLinkError.*", out):
        return cause("java", None, found[0])
    if "Traceback (most recent call last)" in out and (facts := py_facts_of_text(out)):
        found = py_cause(facts, tested, version_of)
        absent = re.match(r"No module named '?([\w.]+)", facts.get("message") or "")
        if absent and of_tools:
            return cause("own-environment", absent[1], found["sentence"])
        # Without a library of the tools environment in the traceback, `/usr/bin/env python3` found the Python of `default`.
        if found and found["kind"] in ("absent-package", "removed") and '"/opt/tools/bin/' in out and "/opt/tools/lib/python" not in out:
            return cause("other-python", None, f"a script of the tools environment runs with the Python of `default`: {found['sentence']}")
        return found
    if (found := re.search(r"^No module named '([\w.]+)'", out, re.M)) and normal(found[1]) == normal(tested):
        if of_tools:
            return cause("own-environment", found[1], found[0])
        return cause("other-python", None, f"the program does not find the module of its own package: {found[0]}")
    if "Execution halted" in out and (facts := r_facts_of_text(out)):
        return r_cause(facts, tested, version_of)
    if NETWORK.search(out):
        return cause("network", None, NETWORK.search(out)[0], host=host_of(out))
    return None


# ---- A use

def distributions_of(module):
    """The names that a distribution with this module can have."""
    name = normal(module)
    return {name, f"{name}-cpu", f"{name}-gpu", f"{name}-headless", f"python-{name}", f"{name}-python", f"py{name}", *DISTRIBUTIONS.get(name, ())}


def declared(found, hard, optional, normalize=str, names_of=lambda name: {name}):
    """Makes the kind of an absent package exact, from the metadata of the tested one."""
    if found["kind"] == "absent-package" and found["object"]:
        names = names_of(normalize(found["object"]))
        if not names & hard:
            kind = "optional-package" if names & optional else "undeclared-package"
            return found | dict(kind=kind, key=f"{kind}: {found['object']}")
    return found


def named_in_text(found, optional, version_of):
    """An author has many words for "this needs a package". The absent optional package in the text is the fact."""
    if found["kind"] not in ("unknown", "refused", "absent-function", "absent-object"):
        return found
    about_packages = re.search(r"\b(?:packages?|install(?:ed)?|library|namespace|requires?|required|needs?|needed)\b", found["sentence"], re.I)
    words = re.findall(NAME, found["sentence"])
    names = [n for n in dict.fromkeys(w.rstrip(".") for w in words) if n in optional and not version_of(n) and (about_packages or "." in n)]
    return found | cause("optional-package", names[-1], found["sentence"]) if names else found


def behind(use, found):
    """R looked for Python and did not find it, and then another error ended the use. None when there is no such fact."""
    text = next((line for line in ANSI.sub("", use.get("out") or "").splitlines() if NO_PYTHON_IN_R.search(line)), None)
    return cause("no-python-in-r", None, text) if text and use["language"] == "R" and found["kind"] != "no-python-in-r" else None


def named_by_warning(found, out):
    """`require()` only warns about an absent package, and a later line then misses what the package has."""
    if found["kind"] in ("absent-function", "absent-object"):
        names = re.findall(rf"there is no package called {Q}({NAME}){Q}", ANSI.sub("", out or ""))
        if names:
            return cause("absent-package", names[-1], f"there is no package called '{names[-1]}', and then: {found['sentence']}")
    return found


def shown_by_network(found, out):
    """The same use passes with the network, thus the network is the cause, whatever its text says."""
    return found | dict(kind="network", object=None, key="network", host=found.get("host") or host_of(out))


def of_use(use, tested, version_of=lambda name: None):
    """`use`: language, rc, signal, timeout, out (the end of the output), facts (of the recorder, or None)."""
    out = use.get("out") or ""
    if use.get("timeout"):
        found = cause("time", "a use", f"it did not end in {use['timeout']} seconds")
    elif use.get("disk"):
        found = cause("disk", "a use", f"it wrote more than {use['disk']:g} GB")
    elif use.get("signal"):
        signal = SIGNALS.get(use["signal"], str(use["signal"]))
        line = next((line for line in ANSI.sub("", out).splitlines() if re.search(r"caught |terminate called|OMP:|Fatal|what\(\)", line)), "")
        found = cause("memory", None, "the kernel stopped it") if use.get("oom_kills") else cause("crash", signal, f"{signal}. {line}")
    else:
        facts = use.get("facts")
        language = use["language"]
        if language == "R":
            facts = facts or r_facts_of_text(out)
            found = facts and r_cause(facts | {"out": out}, tested, version_of)
            found = found and named_by_warning(found, out)
        elif language == "python":
            facts = facts or py_facts_of_text(out)
            found = facts and py_cause(facts | {"out": out}, tested, version_of)
        else:
            found = program_cause(out, tested, version_of)
        # A download that failed gives the next function no data, and that function then stops. `reticulate` also
        # tries a download when it finds no Python, and that one says nothing about the error.
        if (not found or found["kind"] == "refused" and not NO_PYTHON_IN_R.search(out)) and language != "program" and (seen := NETWORK.search(out)):
            text = one_line(facts and facts.get("message") or seen[0])
            found = cause("network", None, text, host=host_of(out))
        if not found:
            text = one_line((facts or {}).get("message")) or one_line("\n".join(out.strip().splitlines()[-3:]))
            found = cause("unknown", None, text or f"exit code {use.get('rc')}, and no output")
    return dict(stage="use", package=tested, by="harness", function=None, function_package=None, version=None) | found


# ---- An install

def of_build_log(log, tested, version_of):
    log = ANSI.sub("", log)
    if found := re.search(r"(\S+\.o): file not recognized.*", log):
        return cause("object-file-in-source", None, found[0])
    if found := re.search(r"undefined reference to [`'](.+?)'", log):
        return cause("link", found[1], found[0])
    if found := re.search(r"fatal error: (\S+): No such file or directory", log):
        return cause("absent-file", found[1], found[0])
    if found := re.search(r"cannot find -l(\S+?):? ", log):
        return cause("absent-file", f"-l{found[1]}", found[0])
    if found := re.search(r"^(?:\S+?:\d+(?::\d+)?: )error: (.+)$", log, re.M):
        return cause("compile", plain(found[1]), found[0])
    if found := re.search(r"configure: error: (.+)", log):
        return cause("configure", plain(found[1]), found[0])
    facts = r_facts_of_text(log)
    found = facts and r_cause(facts | {"out": ""}, tested, version_of)
    if facts and not found and "unable to load R code in package" in log:
        return cause("r-code-of-the-package", None, f"{facts['call'] or ''}: {facts['message'].splitlines()[0]}")
    return found


def of_conflict(conflict):
    reason = conflict.get("reason") or ""
    text = one_line(reason)
    # The versions with a wheel need another version of a package than the base has.
    if found := re.search(r"depends on ([\w.\-]+?)[<>=!~][^ ]* and \1==", reason):
        return cause("conflict", found[1], text)
    if found := re.findall(r"([\w.\-]+)(?:[<>=!~][^ ]*)? ha(?:s|ve) no (?:usable )?wheels", reason):
        names = sorted(set(found))
        return cause("no-wheel", None, f"no wheel for this machine: {', '.join(names)}", package=names[-1], packages=names)
    if "forbidden R package" in reason:
        return cause("tool-needs-r", None, text)
    if found := re.search(r"[Nn]o candidates were found for ([\w.\-]+)|([\w.\-]+)[^\n]* was not found in the package registry|there are no versions of ([\w.\-]+)", reason):
        return cause("absent-in-index", next(g for g in found.groups() if g), text)
    chain = conflict.get("chain") or []
    others = [c["name"] for c in chain if c.get("source") != "project"]
    asked = {c["name"] for c in chain if c.get("source") == "project"}
    if not others:
        named = re.findall(r"([A-Za-z][\w.\-]*?)(?: ?(?:==|>=|<=|<|>|~=|!=) ?[\w.*]+)", reason)
        others = [n for n in named if n not in asked]
    return cause("conflict", others[-1] if others else None, text)


GITHUB_LIMIT = "machine: the limit of the GitHub API"


def of_message(message, tested):
    if "from the GitHub API: its rate limit" in message:
        return cause(*GITHUB_LIMIT.split(": "), message)
    if found := re.search(r"no source gives these R packages: (.+)", message):
        names = re.findall(rf"({NAME})(?: \(needed by [^)]*\))?(?:, |$)", found[1])
        return cause("no-source", ", ".join(names), message, package=names[0] if names else None)
    if found := re.search(r"([\w.\-]+): response exceeds the limit of (\d+) bytes", message):
        return cause("limit", "size of an archive", message, package=found[1])
    if found := re.search(r"PyPI wheel `(.+?)-\d[^`]*` and conda package `(.+)-[^-`]+-[^-`]+` both install", message):
        return cause("same-file", f"{found[1]} and {found[2]}", message)
    if found := re.search(r"the check does not find the package `([^`]+)`", message):
        return cause("lost-in-check", None, message, package=found[1])
    if re.search(r"exceeds (?:the|maximum|a) |more than \d+ bytes", message):
        return cause("limit", plain(message, 60), message)
    if found := re.search(r"a system requirement has no package of conda-forge that we can use[^:]*: (.+?)\. Look for", message):
        return cause("system-requirement", plain(found[1], 60), message)
    if NETWORK.search(message):
        return cause("network", "install", message, host=host_of(message))
    return None


BUILD_KINDS = {"r-package": "undeclared-package", "library": "absent-file", "file": "absent-file", "memory": "memory",
               "no-output": "time", "download": "network", "data-error": "data-code", "data-time": "data-code",
               "data-size": "data-code", "data-no-file": "data-code"}


def of_install(run, tested, version_of=lambda name: None):
    """`run`: rc, step, stopped, result (the JSON document, or None), log (of the last build), oom_kills {step: count}."""
    result, step, log = run.get("result") or {}, run.get("step"), run.get("log") or ""
    outcome, by, found = result.get("outcome"), "product", None
    package = tested
    if run.get("stopped"):
        found, by = cause("time", step, run["stopped"]["reason"]), "harness"
    elif (run.get("oom_kills") or {}).get(step):
        by = "product" if any((f.get("cause") or {}).get("kind") == "memory" for f in (result.get("failures") or [])[-1:]) else "harness"
        found = cause("memory", step, "the kernel stopped a process, because the container had no more memory")
    elif outcome == "conflict":
        found = of_conflict(result["conflict"])
    elif outcome == "needs-attestation":
        found = cause("license-question", None, "it asks a person about a license again after each answer")
    elif outcome == "not-built" and result.get("failures"):
        last = result["failures"][-1]
        package, kind, name = last["package"], last["cause"]["kind"], last["cause"]["name"]
        if kind in BUILD_KINDS:
            what = {"undeclared-package": name, "absent-file": name, "memory": "build", "time": "build", "network": "install", "data-code": kind}[BUILD_KINDS[kind]]
            found = cause(BUILD_KINDS[kind], what, result["message"])
        else:
            found = of_build_log(log, tested, version_of)
            by = "product" if kind == "compiler" else "harness"
    elif outcome == "failed" and result.get("failures"):
        first = result["failures"][0]
        package, detail = first["target"], re.sub(r"^ *\| ?", "", first["detail"], flags=re.M)
        if found := re.search(r"terminated by signal (\d+)", detail):
            found = cause("crash", SIGNALS.get(int(found[1]), found[1]), f"{package}: {detail}")
        elif first["category"] == "r":
            facts = r_facts_of_text(detail) or dict(message=detail)
            found = r_cause(facts, package, version_of)
        elif found := re.search(r"Unknown option: -I", detail):
            found = cause("python-2", None, "the check starts Python with `-I`, and Python 2 does not have this option")
        elif "`bin/*` entry is not a regular file" in detail:
            found = cause("folder-in-bin", None, f"{first['target']}: the check refuses a folder in `bin/`")
        elif first["category"] == "cli" and (found := re.search(r"undefined symbol: (\w+)", detail)):
            found = cause("other-abi", found[1], f"{first['target']}: {found[0]}")
        elif first["category"] == "python":
            facts = py_facts_of_text(detail) or dict(type="Error", message="\n".join(detail.strip().splitlines()[-3:]), frames=[])
            found = py_cause(facts, package.split(".")[0], version_of)
            if not found and "/lib/python2." in detail and facts["type"] in ("ImportError", "SyntaxError"):
                found = cause("not-for-python-2", package, f"the tool has Python 2, and `{package}` needs Python 3: {plain(facts['message'])}")
        else:
            found = program_cause(detail, package, version_of)
        found = found or cause("unknown", None, detail)
    elif outcome == "error":
        error = result["error"]
        found = of_message(error["message"], tested)
        if not found and error["class"] == "network":
            found = cause("network", "install", error["message"], host=error.get("target"))
    elif not result and (run["rc"] >= 125 or run["rc"] < 0):
        found, by = cause("machine", None, f"exit code {run['rc']} with no result. {one_line(log[-300:])}"), "harness"
    if not found:
        text = (result.get("error") or {}).get("message") or result.get("message") or "\n".join(log.strip().splitlines()[-4:])
        found, by = cause("unknown", None, text or f"exit code {run['rc']} with no result"), "nobody"
    return dict(stage=step, package=package, by=by, function=None, function_package=None, version=None) | found
