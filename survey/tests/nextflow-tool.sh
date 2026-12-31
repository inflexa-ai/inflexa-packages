export NXF_OFFLINE=true NXF_HOME="$PWD/n"; printf 'process A { output: stdout\n script: "echo hi" }\nworkflow { A() | view }\n' >m.nf; nextflow -q run m.nf | grep -q hi
echo OK
