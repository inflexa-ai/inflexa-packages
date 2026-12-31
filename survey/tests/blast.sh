printf '>a\nACGTTGCATGCCGATTACGGATCCGTTAACCGGATATCGCGTACGTTAGC\n>b\nTTTTGGGGCCCCAAAATTTTGGGGCCCCAAAATTTGGCCAAATTTGGCCA\n' > d.fa; makeblastdb -in d.fa -dbtype nucl -out d >/dev/null
printf '>q\nGCCGATTACGGATCCGTTAACCGGATATCG\n' > q.fa; blastn -query q.fa -db d -outfmt 6 | tee o; [[ "$(cut -f2,3 o | head -1)" == $'a\t100.000' ]]; echo OK
