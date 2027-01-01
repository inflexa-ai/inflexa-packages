"""The rules of causes.py against the recorded failures of 2026-12-30, whose causes a person wrote.

RUNS=<the folder proof/2026-12-30> python3 -m unittest survey/test_causes.py
"""
import glob
import gzip
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import causes

PROOF = os.environ.get("RUNS", "/Users/stf/repos/github/.inflexa/.bell-labs/lanes/inflexa-packages-survey-108/proof/2026-12-30")
SLOT = "removed: SeuratObject::GetAssayData(slot)"
EXPECTED = {
    "leiden": "refused: base::options: setting scipen=# is out of range", "SCP": SLOT, "sceasy": SLOT, "liana": SLOT,
    "monocle": "removed: dplyr::group_by_", "msigdbr": "network", "STRINGdb": "network", "monocle3": "no-source: bpcells",
    "ReactomePA": "limit: size of an archive", "TCGAbiolinks": "removed: ?::%>%", "SnapATAC": "undeclared-package: doSNOW",
    "SnapATAC+repair": "undeclared-package: plot3D", "hnswlib": "no-wheel", "mappy": "no-wheel", "picard": "tool-needs-r",
    "seurat-wrappers": "undeclared-package: reticulate", "biotite": "no-wheel", "hdbscan": "no-wheel", "edlib": "no-wheel", "openmm": "no-wheel"}
LANGUAGE = {"R": "R", "py": "python", "sh": "program"}


def cause_of_old_row(folder):
    with open(f"{folder}/row.json") as handle:
        row = json.load(handle)
    name = row["id"].split("+")[0]
    if row["rc"] == 0:
        test = next(f for f in os.listdir(f"{PROOF}/survey/tests") if f.rsplit(".", 1)[0] == name)
        with open(f"{folder}/test.log") as handle:
            return causes.of_use(dict(language=LANGUAGE[test.rsplit(".", 1)[1]], rc=row["test_rc"], out=handle.read()), name)
    with open(f"{folder}/result.json") as handle, gzip.open(f"{folder}/log.gz", "rt") as log:
        text = handle.read()
        lines = re.sub(r"^ *\d+\.\d ", "", log.read(), flags=re.M)
        return causes.of_install(dict(rc=row["rc"], step=row["step"], stopped=row["stopped"], result=json.loads(text) if text else None, log=lines), name)


class RecordedFailures(unittest.TestCase):
    def test_each_failure_gets_the_cause_that_a_person_gave(self):
        seen = set()
        for path in glob.glob(f"{PROOF}/runs/*/*/*/row.json"):
            folder = os.path.dirname(path)
            name = os.path.basename(folder)
            with open(path) as handle:
                row = json.load(handle)
            if name in EXPECTED and not row.get("ok"):
                seen.add(name)
                with self.subTest(folder.split("/runs/")[1]):
                    self.assertEqual(cause_of_old_row(folder)["key"], EXPECTED[name])
        self.assertEqual(seen, set(EXPECTED))


class ClaimsOfTheAdvisors(unittest.TestCase):
    def use(self, language="R", tested="mypkg", facts=None, **more):
        return causes.of_use(dict(language=language, rc=1, out="", facts=facts) | more, tested)

    def test_a_module_that_the_package_itself_does_not_have_says_nothing_about_the_base(self):
        for text in ("No module named 'mypkg.sklearn'", "cannot import name 'Old' from 'mypkg.base' (/opt/env/x.py)"):
            kind = "ModuleNotFoundError" if "named" in text else "ImportError"
            found = self.use("python", facts=dict(type=kind, message=text, top_exists=True, frames=[]))
            self.assertEqual(found["kind"], "own-module", text)
        found = self.use("python", facts=dict(type="ModuleNotFoundError", message="No module named 'other.old'", top_exists=True, frames=[]))
        self.assertEqual(found["key"], "removed: other.old")

    def test_an_extra_of_the_package_itself_is_an_optional_package(self):
        text = "HyenaND operators require the optional 'nv' package. Install it with: pip install 'mypkg[hyena]' (equivalently: pip install 'nv>=0.1.1')"
        self.assertEqual(self.use("python", facts=dict(type="ImportError", message=text, frames=[]))["key"], "optional-package: mypkg[hyena]")
        self.assertEqual(self.use("python", facts=dict(type="ImportError", message="To support pdfs, please install 'pdfplumber'.", frames=[]))["key"], "absent-package: pdfplumber")

    def test_an_object_without_an_attribute_is_no_proof_that_the_base_removed_it(self):
        found = self.use("python", facts=dict(type="AttributeError", message="'Tensor' object has no attribute 'x'", name="x", object_type="torch.Tensor", object_top="torch", frames=[]))
        self.assertEqual(found["kind"], "refused")

    def test_a_script_of_a_tool_that_misses_the_environment_of_the_tool(self):
        def program(out):
            return causes.of_use(dict(language="program", rc=1, out=out), "orthofinder")["key"]
        self.assertEqual(program("python: can't open file '/bin/tools/primary_transcript.py': [Errno 2] No such file or directory"), "no-conda-prefix")
        trace = "Traceback (most recent call last):\n  File \"{}\", line 9, in <module>\n    from ete4 import Tree\nModuleNotFoundError: No module named 'ete4'"
        self.assertEqual(program(trace.format("/opt/tools/bin/orthofinder")), "other-python")
        self.assertEqual(program(trace.format("/opt/env/bin/x")), "absent-package: ete4")
        self.assertEqual(program(trace.format("/opt/tools/bin/orthofinder") + "\nran /opt/tools/lib/python3.13/x.py"), "absent-package: ete4")

    def test_the_interpreter_of_a_script_tells_whose_python_runs(self):
        def program(interpreter, module="pandas", tested="augustus"):
            out = f"Traceback (most recent call last):\n  File \"/opt/tools/bin/x.py\", line 12, in <module>\n    import {module}\nModuleNotFoundError: No module named '{module}'\ninterpreter: {interpreter}\n"
            return causes.of_use(dict(language="program", rc=1, out=out), tested)["key"]
        self.assertEqual(program("#!/opt/tools/bin/python3.12"), "own-environment: pandas")
        self.assertEqual(program("#!/opt/tools/bin/python3.12", "imp"), "own-environment: imp")
        self.assertEqual(program("#!/usr/bin/env python3"), "other-python")
        own = "No module named 'busco'\nThere was a problem installing BUSCO\ninterpreter: {}\n"
        self.assertEqual(causes.of_use(dict(language="program", rc=1, out=own.format("#!/opt/tools/bin/python3.12")), "busco")["key"], "own-environment: busco")

    def test_a_module_that_python_removed_is_no_package(self):
        self.assertEqual(self.use("python", facts=dict(type="ModuleNotFoundError", message="No module named 'imp'", frames=[]))["key"], "removed: imp")

    def test_a_script_of_a_tool_that_runs_with_the_perl_of_default(self):
        def program(out, tested="mlst"):
            return causes.of_use(dict(language="program", rc=1, out=out), tested)["key"]
        text = "Can't locate List/MoreUtils.pm in @INC (you may need to install the List::MoreUtils module) (@INC entries checked: {} .) at /opt/tools/bin/mlst line 9."
        self.assertEqual(program(text.format("/opt/env/lib/perl5/5.44/site_perl")), "other-perl")
        self.assertEqual(program(text.format("/opt/tools/lib/perl5/5.32/site_perl")), "absent-perl-module: List::MoreUtils")
        own = "--- busco : exit 1\nNo module named 'busco'\nThere was a problem installing BUSCO or importing one of its dependencies."
        self.assertEqual(program(own, "busco"), "other-python")
        self.assertEqual(program(own, "metaeuk"), "unknown")

    def test_a_program_for_another_machine_is_no_unknown_failure(self):
        for out in ("--- diamond --help: exit 255\nOrbStack ERROR: Dynamic loader not found: /lib64/ld-linux-x86-64.so.2\n\nFor more details and instructions, see https://orb.cx/multiarch",
                    "bash: line 1: /opt/tools/bin/diamond: cannot execute binary file: Exec format error"):
            self.assertEqual(causes.of_use(dict(language="program", rc=255, out=out), "humann")["key"], "other-machine")

    def test_the_refusals_of_the_check_that_the_run_of_300_showed(self):
        def check(category, target, detail):
            return causes.of_install(dict(rc=1, step="check", result=dict(outcome="failed", failures=[dict(category=category, target=target, detail=detail)])), "x")["key"]
        self.assertEqual(check("python", "<interpreter>", "in the environment `tools`: exited with status 2: Unknown option: -I\n      | usage: /opt/tools/bin/python [option] ..."), "python-2")
        text = "in the environment `tools`: exited with status 1: Traceback (most recent call last):\n      |   File \"/opt/tools/lib/python2.7/site-packages/executing/executing.py\", line 36, in <module>\n      |     from functools import lru_cache\n      | ImportError: cannot import name lru_cache"
        self.assertEqual(check("python", "executing", text), "not-for-python-2: executing")
        text = "in the environment `default`: R batch did not finish all 48 namespaces (completed: None): terminated by signal 11: Registered S3 method overwritten by 'lme4':\n      |  *** caught segfault ***"
        self.assertEqual(check("r", "batch-1 (AUCell..nhanesA)", text), "crash: SIGSEGV")
        self.assertEqual(check("cli", "bin/modules (package `ensembl-vep`)", "in the environment `tools`: installed `bin/*` entry is not a regular file"), "folder-in-bin")
        self.assertEqual(check("cli", "bin/freebayes (package `freebayes`)", "in the environment `tools`: exited with status 127: /opt/tools/bin/freebayes: symbol lookup error: /opt/tools/bin/freebayes: undefined symbol: _ZN6vcflib"), "other-abi: _ZN6vcflib")

    def test_an_old_version_with_no_wheel_does_not_hide_the_conflict_of_the_newer_ones(self):
        old = "Because bioservices<=1.11.2 has no usable wheels, we can conclude that bioservices<1.12.0 cannot be used. (1)\n\n"
        new = "Because bioservices>=1.12.0 depends on wrapt>=1.17.2,<2.0.0 and wrapt==2.5.2, we can conclude that bioservices>=1.12.0 cannot be used."
        self.assertEqual(causes.of_conflict(dict(reason=old + new))["key"], "conflict: wrapt")
        self.assertEqual(causes.of_conflict(dict(reason=old))["key"], "no-wheel")

    def test_the_recorder_gives_the_end_of_a_script_and_no_error_of_its_own(self):
        recorder = os.path.join(os.path.dirname(os.path.abspath(__file__)), "recorder.py")
        for code, rc, text in (("import sys; sys.exit(0)", 0, ""), ("import sys; sys.exit(3)", 3, ""), ("raise ValueError('odd')", 1, "ValueError: odd")):
            with tempfile.TemporaryDirectory() as folder:
                with open(f"{folder}/script.py", "w") as handle:
                    handle.write(code)
                done = subprocess.run([sys.executable, recorder, f"{folder}/script.py"], capture_output=True, text=True, env=os.environ | dict(SURVEY_FACTS=f"{folder}/facts"))
            self.assertEqual((done.returncode, (done.stderr.strip().splitlines() or [""])[-1]), (rc, text), code)

    def test_the_builds_that_the_run_of_300_showed(self):
        def build(kind, log):
            failure = dict(package="r-x", cause=dict(kind=kind, name=None))
            return causes.of_install(dict(rc=1, step="build", log=log, result=dict(outcome="not-built", message="failed", failures=[failure])), "x")
        self.assertEqual(build("compiler", "RcppExports.o: file not recognized: file format not recognized\ncollect2: error: ld returned 1 exit status")["key"], "object-file-in-source")
        found = build("unknown", 'Error in setwd("$HOME/x_test") : cannot change working directory\nError: unable to load R code in package ‘x’\nERROR: lazy loading failed for package ‘x’')
        self.assertIn("cannot change working directory", found["sentence"])
        self.assertNotEqual(found["key"], "unknown")

    def test_a_long_detail_of_the_check_has_its_error_at_the_end(self):
        detail = "in the environment `default`: exited with status 1: " + "\n      | /opt/env/a.py:1: SyntaxWarning: invalid escape sequence" * 60 + "\n      | cptac error: Unable to initialize cptac without index file. Please run the package at least once with an internet connection. (<string>, line 5)"
        result = dict(outcome="failed", failures=[dict(category="python", target="cptac", detail=detail)])
        self.assertEqual(causes.of_install(dict(rc=1, step="check", result=result), "cptac")["key"], "network")

    def test_the_limit_of_the_github_api_is_no_fault_of_a_package(self):
        text = "network error for inflexa-r-recipes: network error for linxihui/NNLM: unexpected HTTP status 403 Forbidden from the GitHub API: its rate limit is a possible cause, and a token in `GITHUB_TOKEN` gives a higher one"
        found = causes.of_install(dict(rc=4, step="plan", result=dict(outcome="error", error={"class": "network", "message": text})), "swne")
        self.assertEqual((found["kind"], found["key"]), ("machine", causes.GITHUB_LIMIT))

    def test_the_check_of_the_product_puts_a_bar_before_each_line(self):
        detail = "in the environment `default`: exited with status 1: Traceback (most recent call last):\n      |   File \"<string>\", line 5" + "\n      |   File \"/opt/env/lib/python3.12/site-packages/keras/a.py\", line 1, in <module>" * 40 + "\n      | ModuleNotFoundError: No module named 'tensorflow'"
        result = dict(outcome="failed", failures=[dict(category="python", target="keras", detail=detail)])
        self.assertEqual(causes.of_install(dict(rc=1, step="check", result=result), "keras")["key"], "absent-package: tensorflow")

    def test_a_download_that_failed_before_the_error_is_the_cause(self):
        frames = [dict(package="mypkg", function="f"), dict(package="base", function="paste")]
        out = "[WARN] Failed to download `https://www.x.org/a.tsv` (attempt 1/3); error: cannot open the connection\nError"
        for text, stack in (("subscript out of bounds", frames), ("cannot open the connection", frames[:1])):
            found = self.use(facts=dict(message=text, frames=stack), out=out)
            self.assertEqual((found["key"], found["host"], found["sentence"]), ("network", "www.x.org", text))
        self.assertEqual(self.use(facts=dict(message="subscript out of bounds", frames=frames))["kind"], "refused")

    def test_data_table_has_functions_that_only_give_an_error_on(self):
        frames = [dict(package="mypkg", function="f")] + [dict(package="data.table", function=f) for f in ("setDT", "stopf", "raise_condition")] + [dict(package="base", function="signal")]
        self.assertEqual(self.use(facts=dict(message="odd", frames=frames))["object"], "data.table::setDT: odd")

    def test_a_slot_that_the_class_does_not_have(self):
        frames = [dict(package="mypkg", function="f"), dict(package="methods", function="<function>"), dict(package="base", function="stop")]
        self.assertEqual(self.use(facts=dict(message="'method' is not a slot in class \"jaccard\"", frames=frames))["key"], "absent-slot: jaccard@method")

    def test_a_missing_method_has_one_key_for_each_caller(self):
        keys = {self.use(facts=dict(message="no applicable method for 'filter' applied to an object of class \"list\"", frames=[dict(package="mypkg", function="f"), dict(package="dplyr", function=name)]))["key"]
                for name in ("distinct", "bind_rows")}
        self.assertEqual(keys, {"refused: no method `filter` for list"})

    def test_a_language_is_no_package(self):
        for name in ("Java", "Python"):
            self.assertEqual(self.use(facts=dict(message=f"Please install {name} first", frames=[]))["key"], f"absent-program: {name}")

    def test_a_word_of_an_error_is_no_package(self):
        found = causes.cause("unknown", None, "the units of the columns are not equal")
        self.assertEqual(causes.named_in_text(found, {"units"}, lambda name: None)["kind"], "unknown")
        found = causes.cause("unknown", None, "this needs the units package")
        self.assertEqual(causes.named_in_text(found, {"units"}, lambda name: None)["key"], "optional-package: units")
        found = causes.cause("unknown", None, 'Error in f(ref_genome = "BSgenome.Hsapiens.UCSC.hg19", :')
        self.assertEqual(causes.named_in_text(found, {"BSgenome.Hsapiens.UCSC.hg19"}, lambda name: None)["kind"], "optional-package")

    def test_a_module_can_have_another_name_than_its_distribution(self):
        def one(module, hard=(), optional=()):
            return causes.declared(causes.cause("absent-package", module, "x"), set(hard), set(optional), causes.normal, causes.distributions_of)["kind"]
        self.assertEqual(one("faiss", optional=["faiss-cpu"]), "optional-package")
        self.assertEqual(one("cv2", hard=["opencv-python"]), "absent-package")
        self.assertEqual(one("polars", hard=["numpy"]), "undeclared-package")
        self.assertEqual(one("torch", hard=["torch-geometric"]), "undeclared-package")

    def test_an_absent_column_or_an_own_argument_is_no_removed_function(self):
        def one(name):
            return self.use("python", facts=dict(type="AttributeError", message=f"'DataFrame' object has no attribute '{name}'", name=name, object_type="pandas.DataFrame", object_top="pandas", frames=[]))["kind"]
        self.assertEqual((one("append"), one("leiden")), ("removed", "refused"))
        def argument(module):
            return self.use("python", facts=dict(type="TypeError", message="scrub() got an unexpected keyword argument 'x'", frames=[dict(module=module, function="g")]))["kind"]
        self.assertEqual((argument("mypkg.a"), argument("<script>")), ("removed", "refused"))


class Rules(unittest.TestCase):
    def use(self, language="R", tested="mypkg", facts=None, **more):
        return causes.of_use(dict(language=language, rc=1, out="", facts=facts) | more, tested)

    def test_an_error_that_no_rule_knows_is_unknown_with_its_text(self):
        found = self.use(facts=dict(message="the moon is full", frames=[dict(package="mypkg", function="f"), dict(package="base", function="stop")]))
        self.assertEqual((found["key"], found["sentence"]), ("unknown", "the moon is full"))
        found = causes.of_install(dict(rc=2, step="plan", result=dict(outcome="error", error={"class": "usage", "message": "the moon is full"})), "x")
        self.assertEqual((found["key"], found["sentence"], found["by"]), ("unknown", "the moon is full", "nobody"))

    def test_the_function_that_refuses_is_the_first_of_its_package(self):
        frames = [dict(package="mypkg", function="run"), dict(package="Matrix", function="solve", version="1.8"), dict(package="Matrix", function="inner"),
                  dict(package="base", function="stop"), dict(package="base", function=".handleSimpleError"), dict(package="rlang", function="h")]
        found = self.use(facts=dict(message="bad 12 rows", frames=frames))
        self.assertEqual((found["key"], found["version"]), ("refused: Matrix::solve: bad # rows", "1.8"))

    def test_the_packages_of_r_are_one(self):
        frames = [dict(package="mypkg", function="run"), dict(package="stats", function="lm"), dict(package="base", function="as.data.frame"), dict(package="base", function="stop")]
        self.assertEqual(self.use(facts=dict(message="odd", frames=frames))["key"], "refused: stats::lm: odd")

    def test_an_unused_argument_names_the_function_that_lost_it(self):
        found = self.use(facts=dict(message='unused argument (slot = "data")', call='FetchData(x, slot = "data")', call_package="SeuratObject", frames=[]))
        self.assertEqual(found["key"], "removed: SeuratObject::FetchData(slot)")

    def test_a_lost_import(self):
        found = self.use(facts=dict(message="'aes_' is not an exported object from 'namespace:ggplot2'", frames=[]))
        self.assertEqual(found["key"], "removed: ggplot2::aes_")

    def test_an_object_that_nothing_defines_is_no_refusal(self):
        frames = [dict(package="Seurat", function="FindVariableFeatures"), dict(package="base", function=".handleSimpleError")]
        self.assertEqual(self.use(facts=dict(message="object 'pbmc_small' not found", frames=frames))["key"], "absent-object: pbmc_small")

    def test_a_text_that_names_an_absent_package(self):
        def key(message, **more):
            return self.use(facts=dict(message=message, frames=[dict(package="GiottoUtils", function="package_check"), dict(package="base", function="stop")]), **more)["key"]
        self.assertEqual(key("Failed to install the package(s): ragg. Please install manually."), "absent-package: ragg")
        self.assertEqual(key("Failed to install the package(s): quadbiolab/simspec,qlcMatrix. Please install manually."), "absent-package: simspec")
        self.assertEqual(key("Please install harmony."), "absent-package: harmony")
        self.assertEqual(key("EDASeq package is needed for this function to work. Please install it."), "absent-package: EDASeq")
        self.assertEqual(key("package 'skimage' is not yet installed To install: reticulate::conda_install(envname = 'x')"), "absent-python-module: skimage")

    def test_an_example_that_does_not_fit_its_own_package(self):
        found = self.use(facts=dict(message='unused argument (envname = "x")', call='run(envname = "x")', call_package="mypkg", frames=[]))
        self.assertEqual(found["key"], "own-example")

    def test_a_text_that_is_no_code_is_the_own_example(self):
        for text in ('unexpected symbol in "to add"', "unexpected '->' in \"mat -->\"", "'\\d' is an unrecognized escape in character string (<input>:2:5)"):
            self.assertEqual(self.use(facts=dict(message=text, frames=[]))["key"], "own-example")

    def test_a_download_that_hides_the_reason(self):
        facts = dict(message="Download failed.", frames=[dict(package="mypkg", function="download"), dict(package="base", function="stop")])
        self.assertEqual(self.use(facts=facts, out="curl: (6) Could not resolve host: x.org\n")["key"], "network")
        self.assertEqual(self.use(facts=facts, out="odd\n")["key"], "unknown")
        facts["message"] = "cannot open the connection to 'https://zenodo.org/record/1/files/a.rds'"
        self.assertEqual(self.use(facts=facts)["key"], "network")
        facts["message"] = "GDC server down, try to use this package later"
        self.assertEqual(self.use(facts=facts, out="URL 'https://x.org/status': status was 'Could not resolve hostname'\n")["key"], "network")

    def test_a_package_that_brings_its_own_conda(self):
        for text in ("cannot open URL 'https://repo.anaconda.com/miniconda/Miniconda3-latest-Linux-x86_64.sh'", "Unable to find a conda binary. Use `installGiottoEnvironment()`"):
            self.assertEqual(self.use(facts=dict(message=text, frames=[]))["key"], "absent-program: conda")

    def test_code_that_a_newer_r_refuses(self):
        for text in ("the condition has length > 1", "'length = 2' in coercion to 'logical(1)'"):
            found = self.use(facts=dict(message=text, call='if (class(beta) == "data.frame") {', frames=[dict(package="mypkg", function="f")]))
            self.assertEqual(found["key"], "removed: R::if (a condition with more than one value)")

    def test_an_old_object_of_a_class(self):
        frames = [dict(package="mypkg", function="show"), dict(package="base", function="cat"), dict(package="base", function=".handleSimpleError")]
        self.assertEqual(self.use(facts=dict(message='no slot of name "mmat" for this object of class "snap"', frames=frames))["key"], "absent-slot: snap@mmat")

    def test_two_packages_with_one_file(self):
        text = "materialize error: PyPI wheel `mordredcommunity-2.1.0-py3-none-any.whl` and conda package `mordred-1.2.0-py_1` both install `lib/python3.12/site-packages/mordred/ABCIndex.py`"
        found = causes.of_install(dict(rc=1, step="check", result=dict(outcome="error", error={"class": "io", "message": text})), "mordred")
        self.assertEqual(found["key"], "same-file: mordredcommunity and mordred")

    def test_a_package_that_the_check_loses(self):
        text = "install error: the check does not find the package `google-cloud-sdk` in the environment `tools`"
        found = causes.of_install(dict(rc=1, step="check", result=dict(outcome="error", error={"class": "io", "message": text})), "deepvariant")
        self.assertEqual((found["key"], found["package"]), ("lost-in-check", "google-cloud-sdk"))

    def test_python(self):
        def key(**facts):
            return self.use("python", facts=dict(frames=[]) | facts)["key"]
        self.assertEqual(key(type="ModuleNotFoundError", message="No module named 'torch.nn'"), "absent-package: torch")
        self.assertEqual(key(type="AttributeError", message="module 'numpy' has no attribute 'float_'"), "removed: numpy.float_")
        self.assertEqual(key(type="AttributeError", message="'DataFrame' object has no attribute 'append'", object_type="pandas.DataFrame", object_top="pandas", name="append"),
                         "removed: pandas.DataFrame.append")
        self.assertEqual(key(type="ImportError", message="cannot import name 'x' from partially initialized module 'mypkg.a' (circular)"), "own-module: mypkg.a.x")
        self.assertEqual(key(type="ValueError", message="odd", frames=[dict(module="mypkg.a", function="f")]), "unknown")
        self.assertEqual(key(type="ImportError", message="'pymol' is not installed"), "absent-package: pymol")
        self.assertEqual(key(type="ImportError", message="MDAnalysisTests package not installed."), "absent-package: MDAnalysisTests")
        # The module `sklearn` is of the distribution `scikit-learn`.
        frames = [dict(module="mypkg.a", function="f"), dict(module="sklearn.base", function="fit"), dict(module="sklearn.utils", function="check")]
        self.assertEqual(key(type="ValueError", message="odd", frames=frames, dists={"sklearn": "scikit-learn"}), "refused: sklearn.fit: ValueError: odd")

    def test_a_program(self):
        def key(out):
            return self.use("program", out=out)["key"]
        self.assertEqual(key("x: error while loading shared libraries: libbz2.so.1.0: cannot open shared object file"), "absent-library: libbz2.so.1.0")
        self.assertEqual(key("Can't locate Bio/SeqIO.pm in @INC (you may"), "absent-perl-module: Bio::SeqIO")
        self.assertEqual(key("/opt/tools/bin/x: line 3: java: command not found"), "absent-program: java")
        self.assertEqual(key("--- plotgen --help: exit 127\ntimeout: failed to run command 'plotgen': No such file or directory\ninterpreter: #!/usr/bin/env python2\n"), "absent-interpreter: /usr/bin/env python2")
        self.assertEqual(key("env: 'python2': No such file or directory"), "absent-program: python2")

    def test_a_warning_about_the_locale_is_no_broken_program(self):
        def rc(text, code=1):
            with tempfile.TemporaryDirectory() as folder:
                with open(f"{folder}/tool", "w") as handle:
                    handle.write(f"#!/bin/sh\necho '{text}' >&2\necho 'USAGE: tool'\nexit {code}\n")
                os.chmod(f"{folder}/tool", 0o755)
                script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "program.sh")
                return subprocess.run(["bash", script, f"{folder}/tool"], capture_output=True).returncode
        self.assertEqual(rc("tool: line 5: warning: setlocale: LC_ALL: cannot change locale (en_US.UTF-8): No such file or directory"), 0)
        self.assertEqual(rc("odd", 255), 0)
        self.assertEqual(rc("odd", 139), -11)
        self.assertEqual(rc("tool: line 5: /opt/x/java: No such file or directory"), 1)

    def test_a_failed_program_shows_its_interpreter(self):
        with tempfile.TemporaryDirectory() as folder:
            with open(f"{folder}/tool", "w") as handle:
                handle.write("#!/bin/sh\necho 'Execution halted'\nexit 1\n")
            os.chmod(f"{folder}/tool", 0o755)
            script = os.path.join(os.path.dirname(os.path.abspath(__file__)), "program.sh")
            out = subprocess.run(["bash", script, f"{folder}/tool"], capture_output=True, text=True).stdout
        self.assertEqual(out.splitlines()[-1], "interpreter: #!/bin/sh")

    def test_a_kill_of_the_kernel_is_memory_also_when_the_product_does_not_know_it(self):
        result = dict(outcome="not-built", message="m", failures=[dict(package="r-x", version="1", cause=dict(kind="unknown", name=None), builds=2)])
        found = causes.of_install(dict(rc=1, step="build", result=result, oom_kills={"build": 2}), "x")
        self.assertEqual((found["key"], found["by"]), ("memory: build", "harness"))

    def test_a_stop_of_docker_is_the_machine(self):
        self.assertEqual(causes.of_install(dict(rc=125, step="build", result=None, log="docker: no space"), "x")["kind"], "machine")


if __name__ == "__main__":
    unittest.main()
