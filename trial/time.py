"""time.py <base> <out>: `tidyverse`, then a small package, in one project. With the program of main, and with the one of this commit."""
import json, os, re, shutil, subprocess as sp, sys, time

base, out = sys.argv[1:]
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def install(tag, project, flag, name, log):
    claims = []
    for _ in range(5):
        command = [f"{here}/scripts/project-install.sh", "--project", project, "--base", base, "--provisioner-image", f"{tag}:provisioner",
                   "--runtime-image", f"{tag}:runtime", "--json", f"--{flag}", name]
        if claims:
            path = f"{out}/work/claims.json"
            with open(path, "w") as handle:
                json.dump(dict(schema=1, attestations=claims), handle)
            command += ["--attestations", path]
        began = time.time()
        # Each line of the log gets its second, because the log names each step.
        with open(f"{out}/result.json", "w+") as result:
            run = sp.Popen(command, stdout=result, stderr=sp.PIPE, text=True)
            lines = [f"{time.time() - began:7.1f} {line}" for line in run.stderr]
            code = run.wait()
            result.seek(0)
            text = result.read()
        with open(log, "w") as handle:
            handle.writelines(lines)
        doc = json.loads(text) if text.strip().startswith("{") else {}
        asked = doc.get("packages") or []
        if code != 6 or not asked:
            break
        # The answers of a test person. Nobody uses the packages: the machine ends after the test.
        claims += [dict(ecosystem=p["ecosystem"], name=p["name"], license_sha256=p["license_sha256"], claim="license-permits-use",
                        person="test-person", date=time.strftime("%Y-%m-%d", time.gmtime())) for p in asked]
    print(tag, name, "exit", code, round(time.time() - began, 1), "s", flush=True)
    for line in lines:
        if re.search(r"project-install:|note:", line):
            print("   ", line.rstrip()[:300], flush=True)
    return code


first = f"{out}/work/first"
os.makedirs(first)
if install("new", first, "cran", "tidyverse", f"{out}/first.log"):
    raise SystemExit(1)
for turn in (1, 2):
    for tag in ("old", "new"):
        project = f"{out}/work/{tag}-{turn}"
        shutil.copytree(first, project, symlinks=True)
        install(tag, project, "pypi", "humanize", f"{out}/{tag}-{turn}.log")
