"""tool.py <base> <out> <tool>: installs one tool into an empty project with the new program, and with the
program of the release when the new one stops. Writes <out>/<tool>.json."""
import glob, io, json, os, subprocess as sp, sys, tarfile, time, zipfile

base, out, request = sys.argv[1:]
flag, tool = request.split("=")
request, tool = tool, tool.replace("/", "-")
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Linux reads 256 bytes of a first line.
FIRST = 300


def attempt(project, name, tag, claims):
    command = [f"{here}/scripts/project-install.sh", "--project", project, "--base", base, "--provisioner-image", f"{tag}:provisioner",
               "--runtime-image", f"{tag}:runtime", "--json"] + [word for one in request.split(",") for word in (f"--{flag}", one)]
    if claims:
        path = f"{out}/work/{tool}-{name}.claims.json"
        with open(path, "w") as handle:
            json.dump(dict(schema=1, attestations=claims), handle)
        command += ["--attestations", path]
    with open(f"{out}/{tool}.{name}.log", "w") as log:
        run = sp.run(command, stdout=sp.PIPE, stderr=log, text=True, timeout=3000)
    try:
        return run.returncode, json.loads(run.stdout)
    except ValueError:
        return run.returncode, {"text": run.stdout[-2000:]}


def install(name, tag):
    """An install, with the answers of a test person. Nobody uses the packages: the machine ends after the test."""
    project = f"{out}/work/{tool}-{name}"
    os.makedirs(project)
    began, claims = time.time(), []
    for _ in range(5):
        code, doc = attempt(project, name, tag, claims)
        asked = doc.get("packages") or []
        if code != 6 or not asked:
            break
        claims += [dict(ecosystem=p["ecosystem"], name=p["name"], license_sha256=p["license_sha256"], claim="license-permits-use",
                        person="test-person", date=time.strftime("%Y-%m-%d", time.gmtime())) for p in asked]
    return project, dict(code=code, seconds=round(time.time() - began), outcome=doc.get("outcome"), failures=doc.get("failures"),
                         error=doc.get("error"), warnings=doc.get("warnings"), claims=[c["name"] for c in claims])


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


def probe(name, project):
    """The scripts of the tool in a session, with the program of the release and with the new one."""
    mounts = ["-v", "/mnt/base:/mnt/base:ro", "-v", "/mnt/base/base-env:/opt/env:ro", "-v", f"{here}/old:/old:ro", "-v", f"{here}/trial:/trial:ro"]
    if project:
        mounts += ["-v", f"{project}/gen-1:/gen:ro"]
    with open(f"{out}/{tool}.probe.log", "w") as log:
        run = sp.run(["docker", "run", "--rm", "--init", "--network", "none", "--user", "0:0", *mounts, "new:runtime", "/opt/env/bin/python", "-I", "/trial/probe.py", name],
                     stdout=sp.PIPE, stderr=log, text=True, timeout=2400)
    try:
        return json.loads(run.stdout)
    except ValueError:
        return dict(error=run.returncode, text=run.stdout[-500:])


record = {"tool": tool}
if tool == "BASE":
    record["probe"] = probe("BASE", None)
    with open(f"{out}/{tool}.json", "w") as handle:
        json.dump(record, handle)
    print(tool, json.dumps(record["probe"].get("plots") or record["probe"])[:1500])
    sys.exit()
project, record["new"] = install("new", "new")
try:
    record["lines"] = programs(project)
except Exception as err:
    record["lines"] = repr(err)
if os.path.isfile(f"{project}/gen-1/project.lock"):
    record["probe"] = probe(tool, project)
if record["new"]["code"] != 0:
    _, record["old"] = install("old", "trial")
with open(f"{out}/{tool}.json", "w") as handle:
    json.dump(record, handle)
print(tool, record["new"]["code"], record["new"]["seconds"], "s", "old", record.get("old", {}).get("code"), json.dumps(record["new"]["failures"] or record["new"]["error"])[:600], flush=True)
