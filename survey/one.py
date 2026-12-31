"""one.py <base> <out> <id> <flag> <request> [<extra arguments>]: one install into a new project, then its test."""
import gzip
import hashlib
import json
import os
import shutil
import signal
import subprocess as sp
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
BASE, RESULTS, ID, FLAG, REQUEST = sys.argv[1:6]
EXTRA = sys.argv[6].split() if len(sys.argv) > 6 else []
if os.path.exists(f"{HERE}/data/{ID}.R"):
    with open(f"{HERE}/data/{ID}.R") as code:
        EXTRA += ["--data", f"r-{REQUEST.lower()}={code.read()}"]
RUNTIME, PROVISIONER = os.environ["RUNTIME_IMAGE"], os.environ["PROVISIONER_IMAGE"]
WORK = f"{os.environ['WORK']}/{ID}"
OUT = f"{RESULTS}/{ID}"
WHO = f"{os.getuid()}:{os.getgid()}"
SOLVE_LIMIT, LIMIT = 900, 3600
LOCKED = ["docker", "run", "--rm", "--init", "--user", WHO, "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
          "--network", "none", "--read-only"]

project = f"{WORK}/project"
os.makedirs(project)
os.makedirs(OUT)


def tree(root):
    return sorted(os.path.relpath(os.path.join(d, n), root) for d, ds, fs in os.walk(root) for n in ds + fs)


def install(claims):
    command = [f"{REPO}/scripts/project-install.sh", "--json", "--project", project, "--base", BASE, "--cache", f"{WORK}/cache",
               "--provisioner-image", PROVISIONER, "--runtime-image", RUNTIME, FLAG, REQUEST, *EXTRA]
    if claims:
        with open(f"{WORK}/claims.json", "w") as handle:
            json.dump(dict(schema=1, attestations=claims), handle)
        command += ["--attestations", f"{WORK}/claims.json"]
    start, steps, stopped = time.time(), [], None
    with open(f"{OUT}/result.json", "wb") as out, gzip.open(f"{OUT}/log.gz", "at") as log:
        process = sp.Popen(command, stdout=out, stderr=sp.PIPE, text=True, errors="replace", start_new_session=True)

        def read():
            for line in process.stderr:
                now = time.time() - start
                if line.startswith("project-install: ") and (len(line.split()) == 2 or "check on the ready base" in line):
                    steps.append((line.split(maxsplit=1)[1].strip(), now))
                log.write(f"{now:7.1f} {line}")

        reader = threading.Thread(target=read)
        reader.start()
        while process.poll() is None:
            time.sleep(1)
            now = time.time() - start
            if stopped:
                if now - stopped["at"] > 60:
                    sp.run("docker ps -q | xargs -r docker kill", shell=True)
            elif now > LIMIT:
                stopped = dict(reason="more than 60 minutes", at=now)
            elif steps and steps[-1][0] in ("plan", "lock") and now - steps[-1][1] > SOLVE_LIMIT:
                stopped = dict(reason=f"`{steps[-1][0]}` more than 15 minutes", at=now)
            if stopped and stopped["at"] == now:
                os.killpg(process.pid, signal.SIGTERM)
        reader.join()
    total = time.time() - start
    ends = [at for _, at in steps[1:]] + [total]
    return dict(id=ID, flag=FLAG, request=REQUEST, extra=EXTRA, rc=process.returncode, seconds=round(total, 1), stopped=stopped,
                step=steps[-1][0] if steps else None,
                steps=[(name, round(end - at, 1)) for (name, at), end in zip(steps, ends)], project_after=tree(project)[:20])


def claims_of_a_test_person(claims):
    """The answer of the question of exit code 6. Nobody uses the packages: the machine ends after the test."""
    with open(f"{OUT}/result.json") as handle:
        packages = json.load(handle)["packages"]
    os.rename(f"{OUT}/result.json", f"{OUT}/question-{len(asked) + 1}.json")
    asked.append([{k: v for k, v in p.items() if k not in ("text", "texts")} for p in packages])
    new = [dict(ecosystem=p["ecosystem"], name=p["name"], license_sha256=p["license_sha256"], claim="license-permits-use",
                person="test-person", date="2026-12-30") for p in packages]
    return claims + [c for c in new if c not in claims]


def licenses_of(generation, archives):
    """The SHA-256 of each license text in a new archive. The texts go to the results."""
    found = {}
    for env, names in archives.items():
        for name in names:
            if not name.endswith(".conda"):
                continue
            into = f"{WORK}/archives/{name}"
            os.makedirs(into)
            sp.run(["unzip", "-q", f"{generation}/custom-pkgs/{env}/{name}", "-d", into], check=True)
            for part in (p for p in os.listdir(into) if p.endswith(".tar.zst")):
                sp.run(["tar", "--zstd", "-xf", f"{into}/{part}", "-C", into, "--wildcards", "info/licenses/*"], stderr=sp.DEVNULL)
            for file in tree(f"{into}/info/licenses"):
                path = f"{into}/info/licenses/{file}"
                if os.path.isfile(path):
                    with open(path, "rb") as text:
                        found.setdefault(name, {})[file] = hashlib.sha256(text.read()).hexdigest()
            if os.path.isdir(f"{into}/info/licenses") and name.startswith((f"r-{ID.lower()}-", "r-bpcells-")):
                shutil.copytree(f"{into}/info/licenses", f"{OUT}/licenses/{name}")
    return found


def try_function(row):
    generation = f"{project}/gen-1"
    row["new_archives"] = {env: sorted(os.listdir(f"{generation}/custom-pkgs/{env}")) for env in os.listdir(f"{generation}/custom-pkgs")}
    row["licenses"] = licenses_of(generation, row["new_archives"])
    shutil.copy(f"{generation}/project.toml", OUT)
    with open(f"{generation}/project.lock", "rb") as lock, gzip.open(f"{OUT}/project.lock.gz", "wb") as copy:
        shutil.copyfileobj(lock, copy)
    names = {n.rsplit(".", 1)[0]: n for n in os.listdir(f"{HERE}/tests")}
    name = names.get(ID) or names[ID.split("+")[0]]
    env = "tools" if FLAG == "--tool" else "default"
    extension = name.rsplit(".", 1)[1]
    run = {"R": "Rscript --vanilla", "py": "python", "sh": "bash -euo pipefail"}[extension]
    # Python takes a module from the folder of the script first, thus the script must not have the name of the package.
    script_path = f"/survey_test.{extension}"
    # A session has the two prefixes, and a tool can take a program of the other one.
    places = [("default", "/opt/env")] + ([("tools", "/opt/tools")] if env == "tools" else [])
    script = "".join(f"inflexa-pkg materialize --lock /gen/project.lock --env {e} --prefix {at} --pkg-cache /base/pkg-cache "
                     f"$([ ! -d /gen/custom-pkgs/{e} ] || echo --custom-pkgs /gen/custom-pkgs/{e}) >&2; " for e, at in places)
    script += '[ ! -d /opt/env/share/inflexa/home ] || cp -Rn /opt/env/share/inflexa/home/. "$HOME/"; '
    script += f"cd /work; timeout 900 {run} {script_path}"
    mounts = []
    for e, at in places:
        os.mkdir(f"{WORK}/prefix-{e}")
        mounts += ["-v", f"{WORK}/prefix-{e}:{at}"]
    # The data that the package gets at its first use: one time with the network, then the test without it.
    seed = f"{HERE}/seed/{ID}.R"
    if os.path.exists(seed):
        os.mkdir(f"{WORK}/seed")
        prepare = script.split("cd /work;")[0] + "cd /seed; timeout 900 Rscript --vanilla /seed.R"
        at_install = [a for a in LOCKED if a not in ("--network", "none")]
        first = sp.run(at_install + ["-e", "HOME=/seed", "-v", "/tmp", "-v", f"{WORK}/seed:/seed", "-v", f"{BASE}:/base:ro",
                       "-v", f"{generation}:/gen:ro", "-v", f"{seed}:/seed.R:ro", *mounts, RUNTIME, "bash", "-euo", "pipefail", "-c", prepare],
                       stdout=sp.PIPE, stderr=sp.STDOUT, text=True, errors="replace")
        with open(f"{OUT}/seed.log", "w") as log:
            log.write(first.stdout)
        row["seed"] = dict(rc=first.returncode, files={f: os.path.getsize(f"{WORK}/seed/{f}") for f in tree(f"{WORK}/seed")})
        for e, at in places:
            os.rename(f"{WORK}/prefix-{e}", f"{WORK}/used-{e}")
            os.mkdir(f"{WORK}/prefix-{e}")
        mounts += ["-v", f"{WORK}/seed:/seed:ro"]
        script = script.replace("cd /work;", "cp -R /seed/. /work/; cd /work;")
    start = time.time()
    done = sp.run(LOCKED + ["-e", "HOME=/work", "-v", "/tmp", "--mount", "type=tmpfs,target=/work,tmpfs-mode=1777",
                            "-v", f"{BASE}:/base:ro", "-v", f"{generation}:/gen:ro", "-v", f"{HERE}/tests/{name}:{script_path}:ro",
                            *mounts, RUNTIME, "bash", "-euo", "pipefail", "-c", script],
                  stdout=sp.PIPE, stderr=sp.STDOUT, text=True, errors="replace")
    with open(f"{OUT}/test.log", "w") as log:
        log.write(done.stdout)
    row.update(test_rc=done.returncode, test_seconds=round(time.time() - start, 1),
               ok=done.returncode == 0 and any(line.startswith("OK") for line in done.stdout.splitlines()))


asked, claims = [], []
least = [shutil.disk_usage("/").free]
first_free = least[0]


def watch():
    while True:
        least[0] = min(least[0], shutil.disk_usage("/").free)
        time.sleep(1)


threading.Thread(target=watch, daemon=True).start()
row = install(claims)
seconds = row["seconds"]
while row["rc"] == 6 and len(asked) < 5:
    claims = claims_of_a_test_person(claims)
    row = install(claims)
    seconds += row["seconds"]
row.update(disk_gib=round((first_free - least[0]) / 2**30, 2), asked=asked, last_seconds=row["seconds"], seconds=round(seconds, 1))
if row["rc"] == 0:
    try_function(row)
with open(f"{OUT}/row.json", "w") as handle:
    json.dump(row, handle, indent=1)
print("SURVEY", json.dumps({k: row.get(k) for k in ("id", "rc", "ok", "seconds", "step", "stopped", "steps", "project_after", "test_rc", "asked", "disk_gib", "seed", "licenses")}))
