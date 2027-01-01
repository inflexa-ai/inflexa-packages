"""wheels.py <base> <out> <flag=request>: installs one request into an empty project with the new program, then loads the
package together with the wheels of the base that it uses. Writes <out>/<request>.json."""
import json, os, subprocess as sp, sys, time

base, out, request = sys.argv[1:]
flag, name = request.split("=")
here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SNAKE = """import os, subprocess, sphinx, docutils
os.chdir('/tmp'); open('Snakefile', 'w').write("rule all:\\n    output: 'x.txt'\\n    shell: 'echo made > {output}'\\n")
subprocess.run(['snakemake', '-c1'], check=True); print(open('x.txt').read(), docutils.__version__, sphinx.__version__)"""
TESTS = {
    "scikit-allel": """import allel, zarr, numpy as np, dask, matchms
g = allel.GenotypeArray([[[0, 0], [0, 1]], [[1, 1], [0, 1]]])
z = zarr.array(np.asarray(g), chunks=(1, 2, 2))
print(g.count_alleles().tolist(), allel.GenotypeDaskArray(z).count_alleles().compute().tolist(), zarr.__version__, matchms.__version__)""",
    "snakemake": SNAKE,
    "pytdc": """from tdc import Evaluator
print(Evaluator('ROC-AUC')([0, 1, 1, 0], [.1, .9, .8, .3]))
from tdc.chem_utils import MolConvert
print(sum(MolConvert('SMILES', 'ECFP4')('CCO')))""",
    "deeppurpose": """import torch
from DeepPurpose import utils, DTI
config = utils.generate_config(drug_encoding='MPNN', target_encoding='CNN')
print(torch.__version__, type(DTI.model_initialize(**config)).__name__)""",
    "episcanpy": "import episcanpy as epi, pysam; print(epi.__version__, pysam.__version__)",
    "mordred": """from mordred import Calculator, descriptors
from rdkit import Chem
print(Calculator(descriptors, ignore_3D=True)(Chem.MolFromSmiles('CCO'))[:3])""",
    "bioservices": "import bioservices, requests_cache, torch; print(bioservices.version, requests_cache.__version__, torch.__version__)",
    "econml": """import numpy as np, shap
from econml.dml import LinearDML
r = np.random.default_rng(0); X = r.normal(size=(200, 2)); T = r.normal(size=200)
print(LinearDML().fit(2 * T + X[:, 0], T, X=X).effect(X[:2]))""",
    "haddock3": "import haddock, plotly, Bio; print(plotly.__version__, Bio.__version__)",
}


def attempt(tag, claims, kind):
    project = f"{out}/work/{name}-{kind}"
    os.makedirs(project, exist_ok=True)
    command = [f"{here}/scripts/project-install.sh", "--project", project, "--base", base, "--provisioner-image", f"{tag}:provisioner",
               "--runtime-image", f"{tag}:runtime", "--json", f"--{flag}", name]
    if claims:
        path = f"{out}/work/{name}-{kind}.claims.json"
        with open(path, "w") as handle:
            json.dump(dict(schema=1, attestations=claims), handle)
        command += ["--attestations", path]
    with open(f"{out}/{name}.{kind}.log", "w") as log:
        run = sp.run(command, stdout=sp.PIPE, stderr=log, text=True, timeout=3000)
    try:
        return project, run.returncode, json.loads(run.stdout)
    except ValueError:
        return project, run.returncode, {"text": run.stdout[-2000:]}


def install(tag, kind):
    """An install, with the answers of a test person. Nobody uses the packages: the machine ends after the test."""
    began, claims = time.time(), []
    for _ in range(5):
        project, code, doc = attempt(tag, claims, kind)
        asked = doc.get("packages") or []
        if code != 6 or not asked:
            break
        claims += [dict(ecosystem=p["ecosystem"], name=p["name"], license_sha256=p["license_sha256"], claim="license-permits-use",
                        person="test-person", date=time.strftime("%Y-%m-%d", time.gmtime())) for p in asked]
    record = dict(code=code, seconds=round(time.time() - began), doc=doc, claims=[c["name"] for c in claims])
    if os.path.isfile(f"{project}/gen-1/project.lock"):
        script = ('inflexa-pkg materialize --env default --prefix /opt/env --lock /gen/project.lock --pkg-cache /mnt/base/pkg-cache '
                  '$([ -d /gen/custom-pkgs/default ] && echo --custom-pkgs /gen/custom-pkgs/default) >/dev/null && '
                  'export PATH=/opt/env/bin:$PATH HOME=/tmp && exec python -c "$CODE"')
        run = sp.run(["docker", "run", "--rm", "--init", "--network", "none", "--user", "0:0", "-v", "/mnt/base:/mnt/base:ro", "-v", f"{project}/gen-1:/gen:ro",
                      "-e", f"CODE={TESTS[name]}", "--entrypoint", "sh", "new:runtime", "-c", script], stdout=sp.PIPE, stderr=sp.STDOUT, text=True, timeout=2400)
        record["test"] = dict(code=run.returncode, text=run.stdout[-3000:])
    return record


record = {"request": request, "new": install("new", "new")}
if True:
    record["old"] = install("trial", "old")
with open(f"{out}/{name}.json", "w") as handle:
    json.dump(record, handle)
for kind in ("new", "old"):
    if kind in record:
        r = record[kind]
        print(kind, name, "install", r["code"], r["seconds"], "s; test", json.dumps(r.get("test"))[-700:], json.dumps(r["doc"].get("failures") or r["doc"].get("error"))[:600], flush=True)
