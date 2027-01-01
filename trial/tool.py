"""tool.py <base> <out> <tool>: installs one tool into an empty project with the new program, and with the
program of the release when the new one stops. Writes <out>/<tool>.json."""
import glob, io, json, os, subprocess as sp, sys, tarfile, time, zipfile

base, out, request = sys.argv[1:]
flag, tool = request.split("=")
request, tool = tool, tool.replace("/", "-")
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Linux reads 256 bytes of a first line.
FIRST = 300


def install(name, tag):
    project = f"{out}/work/{tool}-{name}"
    os.makedirs(project)
    began = time.time()
    with open(f"{out}/{tool}.{name}.log", "w") as log:
        run = sp.run([f"{here}/scripts/project-install.sh", "--project", project, "--base", base, "--provisioner-image", f"{tag}:provisioner",
                      "--runtime-image", f"{tag}:runtime", "--json", f"--{flag}", request], stdout=sp.PIPE, stderr=log, text=True, timeout=3000)
    try:
        doc = json.loads(run.stdout)
    except ValueError:
        doc = {"text": run.stdout[-2000:]}
    return project, dict(code=run.returncode, seconds=round(time.time() - began), outcome=doc.get("outcome"), failures=doc.get("failures"),
                         error=doc.get("error"), warnings=doc.get("warnings"))


def programs(project):
    """The first line of each script of `bin/` of the archives of the project."""
    found = {}
    for path in glob.glob(f"{project}/gen-1/custom-pkgs/tools/**/*.conda", recursive=True) + glob.glob(f"{project}/gen-1/custom-pkgs/tools/**/*.tar.bz2", recursive=True):
        if path.endswith(".conda"):
            with zipfile.ZipFile(path) as archive:
                part = next(n for n in archive.namelist() if n.startswith("pkg-"))
                data = sp.run(["zstd", "-dc"], input=archive.read(part), stdout=sp.PIPE, check=True).stdout
            archive = tarfile.open(fileobj=io.BytesIO(data))
        else:
            archive = tarfile.open(path)
        for member in archive:
            if member.name.startswith("bin/") and member.isfile():
                head = archive.extractfile(member).read(FIRST)
                if head.startswith(b"#!"):
                    line = head.split(b"\n")[0].decode(errors="replace")
                    found.setdefault(line, []).append(member.name)
    return {line: [len(names), names[0]] for line, names in found.items()}


record = {"tool": tool}
project, record["new"] = install("new", "new")
try:
    record["lines"] = programs(project)
except Exception as err:
    record["lines"] = repr(err)
if record["new"]["code"] != 0:
    _, record["old"] = install("old", "trial")
with open(f"{out}/{tool}.json", "w") as handle:
    json.dump(record, handle)
print(tool, record["new"]["code"], record["new"]["seconds"], "s", "old", record.get("old", {}).get("code"), json.dumps(record["new"]["failures"] or record["new"]["error"])[:600], flush=True)
