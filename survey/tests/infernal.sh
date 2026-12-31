cat >a.sto <<"X"
# STOCKHOLM 1.0
s1 GGGAAACCCAGGGAAACCC
s2 GCGAAACGCAGCGAAACGC
#=GC SS_cons <<<___>>>:<<<___>>>
//
X
cmbuild -F a.cm a.sto >/dev/null; [[ "$(cmstat a.cm | grep -vc "^#")" -ge 1 ]]
echo OK
