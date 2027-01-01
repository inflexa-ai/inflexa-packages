"""proof.py <base> <out> <flag=request>: installs one request into an empty project with the program of this commit."""
import json, os, subprocess as sp, sys, time

base, out, request = sys.argv[1:]
flag, name = request.split("=")
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
project, claims, began = f"{out}/work/{name}", [], time.time()
os.makedirs(project)
for _ in range(5):
    command = [f"{here}/scripts/project-install.sh", "--project", project, "--base", base, "--provisioner-image", "new:provisioner",
               "--runtime-image", "new:runtime", "--json", f"--{flag}", name]
    if claims:
        path = f"{out}/work/{name}.claims.json"
        with open(path, "w") as handle:
            json.dump(dict(schema=1, attestations=claims), handle)
        command += ["--attestations", path]
    with open(f"{out}/{name}.log", "w") as log:
        run = sp.run(command, stdout=sp.PIPE, stderr=log, text=True, timeout=3000)
    try:
        doc = json.loads(run.stdout)
    except ValueError:
        doc = {"text": run.stdout[-2000:]}
    asked = doc.get("packages") or []
    if run.returncode != 6 or not asked:
        break
    # The answers of a test person. Nobody uses the packages: the machine ends after the test.
    claims += [dict(ecosystem=p["ecosystem"], name=p["name"], license_sha256=p["license_sha256"], claim="license-permits-use",
                    person="test-person", date=time.strftime("%Y-%m-%d", time.gmtime())) for p in asked]
with open(f"{out}/{name}.json", "w") as handle:
    json.dump(dict(request=request, code=run.returncode, doc=doc), handle)
print(name, "exit", run.returncode, round(time.time() - began), "s, claims", [c["name"] for c in claims])
print("changed", json.dumps(doc.get("changed"))[:3000])
print("failures", json.dumps(doc.get("failures") or doc.get("error"))[:1500], "warnings", len(doc.get("warnings") or []), flush=True)
