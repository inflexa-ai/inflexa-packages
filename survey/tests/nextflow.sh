export NXF_OFFLINE=true NXF_HOME="$PWD/n"
cat >m.nf <<'EOF'
process A {
    output:
    stdout

    script:
    """
    echo hi
    """
}

workflow {
    A().view()
}
EOF
nextflow -q run m.nf | grep -q hi
echo OK
