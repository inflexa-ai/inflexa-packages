import os
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))


class InOrder(unittest.TestCase):
    def test_a_plot_stays_open_for_the_next_example_as_in_the_public_check(self):
        with tempfile.TemporaryDirectory() as folder:
            for name, code in (("a", "plot(1)\nx <- 1"), ("b", "title('t')"), ("c", "x")):
                with open(f"{folder}/{name}.R", "w") as handle:
                    handle.write(code + "\n")
            with open(f"{folder}/index.tsv", "w") as handle:
                handle.write("a.R\ta\tplain\nb.R\tb\tplain\nc.R\tc\tplain\n")
            subprocess.run(["Rscript", "--vanilla", f"{HERE}/in-order.R", folder], cwd=folder, env=os.environ | {"SURVEY_FACTS": f"{folder}/facts"}, check=True, capture_output=True)
            with open(f"{folder}/facts") as handle:
                self.assertEqual([line.rstrip("\n").split("\t") for line in handle], [["a", "ok", ""], ["b", "ok", ""], ["c", "fail", "object 'x' not found"]])


if __name__ == "__main__":
    unittest.main()
