printf 'rule all:\n  input: "o.txt"\nrule a:\n  output: "o.txt"\n  shell: "echo hi > {output}"\n' > Snakefile; snakemake --cores 1 2>&1 | tail -3; [[ "$(cat o.txt)" == hi ]]; echo OK
