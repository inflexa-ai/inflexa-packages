printf ">a\nMKTAYIAKQRQISFVKSHFSRQLEERLGLIEVQAPILSRVGDGTQDNLSGAEKAVQVKVKALPDAQFEVVHSLAKWKR\n" > p.fa; diamond makedb --in p.fa -d d --quiet; diamond blastp -q p.fa -d d --quiet -p 1 | tee o; [[ "$(cut -f3 o)" == 100 ]]
echo OK
