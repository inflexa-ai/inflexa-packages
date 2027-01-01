"""probe.py <name>: starts each script of the new packages in /opt/tools as a session does, with the program of the
release (/old/inflexa-pkg) and with the new one. Prints one JSON document. Runs in the runtime image as root."""
import concurrent.futures as cf, glob, json, os, re, shutil, subprocess as sp, sys

name = sys.argv[1]
TOOLS, SYSTEM = "/opt/tools", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
SESSION, IN_TOOL = f"/opt/env/bin:{SYSTEM}:{TOOLS}/bin", f"{TOOLS}/bin:{SYSTEM}"
ERRORS = re.compile(r"ModuleNotFoundError|ImportError|DistributionNotFound|PackageNotFoundError|can't open file '|No module named |Can't locate .* in @INC|Can't open perl script|there is no package called|cannot open file '|Could not find or load main class|Unable to access jarfile|cannot load such file -- |bad interpreter")


def materialize(program):
    for entry in [f"{TOOLS}/{name}" for name in (os.listdir(TOOLS) if os.path.isdir(TOOLS) else [])]:
        shutil.rmtree(entry) if os.path.isdir(entry) and not os.path.islink(entry) else os.remove(entry)
    lock, more = ("/mnt/base/base.lock", []) if name == "BASE" else ("/gen/project.lock", ["--custom-pkgs", "/gen/custom-pkgs/tools"])
    if more and not os.path.isdir(more[1]):
        more = []
    sp.run([program, "materialize", "--env", "tools", "--prefix", TOOLS, "--lock", lock, "--pkg-cache", "/mnt/base/pkg-cache", *more], check=True, stdout=sp.DEVNULL, stderr=sys.stderr)


def first_line(path):
    try:
        with open(path, "rb") as file:
            head = file.read(600)
    except OSError:
        return None
    return head.split(b"\n")[0].decode(errors="replace") if head.startswith(b"#!") else None


def start(path, folders):
    work = f"/tmp/work-{os.getpid()}-{os.path.basename(path)}"
    os.makedirs(work, exist_ok=True)
    try:
        run = sp.run([path, "--help"], stdin=sp.DEVNULL, stdout=sp.PIPE, stderr=sp.STDOUT, timeout=25, cwd=work,
                     env=dict(PATH=folders, HOME=work, TMPDIR=work, LC_ALL="C", MPLBACKEND="Agg"))
        text = run.stdout[-20000:].decode(errors="replace")
        code = run.returncode
    except sp.TimeoutExpired:
        return [None, "time"]
    except OSError as err:
        return [None, str(err)]
    finally:
        shutil.rmtree(work, ignore_errors=True)
    found = ERRORS.search(text)
    bad = code in (126, 127) or code != 0 and found
    line = text[max(0, text.rfind("\n", 0, found.start())):found.end() + 120].strip() if found else text.strip()[-160:]
    return [code, line] if bad else [code, None]


def start_all(scripts, folders):
    with cf.ThreadPoolExecutor(4) as pool:
        return dict(zip(scripts, pool.map(lambda of: start(f"{TOOLS}/{of}", folders), scripts)))


def absent_modules(text, language):
    """What the script names anywhere, and the interpreter of the session has and the one of the tool has not."""
    if language == "python":
        names = sorted(set(re.findall(r"^\s*(?:import|from)\s+([A-Za-z_]\w*)", text, re.M)))
        code = "import sys, json\ntry:\n from importlib.util import find_spec as find\nexcept ImportError:\n from pkgutil import find_loader as find\nsys.path[0:1]=['/opt/tools/bin']\nprint(json.dumps([n for n in sys.argv[1:] if n in sys.builtin_module_names or n in sys.modules or find(n)]))"
        programs = ["/opt/env/bin/python", f"{TOOLS}/bin/python"]
    else:
        names = sorted(set(re.findall(r"^\s*(?:use|require)\s+([A-Z]\w*(?:::\w+)*)", text, re.M)))
        code = "my @f; for my $n (@ARGV) { (my $p = \"$n.pm\") =~ s{::}{/}g; push @f, qq(\"$n\") if grep { -e \"$_/$p\" } @INC } print '[' . join(',', @f) . ']'"
        programs = ["/opt/env/bin/perl", f"{TOOLS}/bin/perl"]
    if not names:
        return []
    have = []
    for program in programs:
        run = sp.run([program, "-W", "ignore", "-c", code, *names] if language == "python" else [program, "-e", code, *names], stdout=sp.PIPE, stderr=sp.PIPE, text=True)
        try:
            have.append(set(json.loads(run.stdout)))
        except ValueError:
            return [f"no answer of {program}: {run.stderr[-200:]}"]
    return sorted(have[0] - have[1])


materialize("/old/inflexa-pkg")
scripts, owner = {}, {}
for path in glob.glob(f"{TOOLS}/conda-meta/*.json"):
    record = json.load(open(path))
    if name != "BASE" and os.path.exists(f"/mnt/base/base-tools/conda-meta/{os.path.basename(path)}"):
        continue
    for file in (p["_path"] for p in record["paths_data"]["paths"]):
        line = first_line(f"{TOOLS}/{file}") if re.fullmatch(r"bin/[^/]+", file) else None
        if line and not line[2:].strip().startswith(f"{TOOLS}/") and os.access(f"{TOOLS}/{file}", os.X_OK):
            scripts[file], owner[file] = line, record["name"]
programs = set(os.listdir(f"{TOOLS}/bin"))
old = start_all(scripts, SESSION)
in_tool = start_all(scripts, IN_TOOL)
materialize("/usr/local/bin/inflexa-pkg")
new = {of: first_line(f"{TOOLS}/{of}") for of in scripts}
changed = [of for of in scripts if new[of] != scripts[of]]
after = start_all(changed, SESSION)
rows = []
for of, line in scripts.items():
    words = [w for w in re.split(r"\s+", line[2:].strip()) if w]
    words = [w for w in words if os.path.basename(w) != "env" and w != "-S"]
    wants = os.path.basename(words[0]) if words else ""
    language = next((l for l in ("python", "perl") if wants.startswith(l)), None)
    row = dict(file=of, package=owner[of], line=line, wants=wants, in_tools=wants in programs, old=old[of], in_tool=in_tool[of])
    if of in changed:
        text = open(f"{TOOLS}/{of}", errors="replace").read()
        row.update(new_line=new[of], new=after[of], absent=absent_modules(text, language) if language else [])
    rows.append(row)
result = dict(rows=rows)
if name == "BASE":
    result["plots"] = plots = {}
    vcf = "##fileformat=VCFv4.2\n##contig=<ID=1,length=1000>\n##FORMAT=<ID=GT,Number=1,Type=String,Description=\"G\">\n#CHROM\tPOS\tID\tREF\tALT\tQUAL\tFILTER\tINFO\tFORMAT\ta\n" + "".join(f"1\t{10 * n}\t.\tA\t{'CGT'[n % 3]}\t{30 + n}\tPASS\t.\tGT\t0/1\n" for n in range(1, 40))
    for which, program in (("old", "/old/inflexa-pkg"), ("new", "/usr/local/bin/inflexa-pkg")):
        materialize(program)
        os.makedirs(f"/tmp/{which}", exist_ok=True)
        open(f"/tmp/{which}/a.vcf", "w").write(vcf)
        run = sp.run("bcftools stats -s - a.vcf > a.stats && plot-vcfstats -P -p out a.stats; echo exit $?; ls out | grep -c png", shell=True, cwd=f"/tmp/{which}",
                     env=dict(PATH=SESSION, HOME=f"/tmp/{which}", LC_ALL="C"), stdout=sp.PIPE, stderr=sp.STDOUT, text=True)
        plots[which] = run.stdout[-1500:]
print(json.dumps(result))
