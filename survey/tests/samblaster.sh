printf "@HD\tVN:1.6\n@SQ\tSN:c1\tLN:1000\n" >a.sam; for i in 1 2; do printf "r$i\t99\tc1\t100\t60\t10M\t=\t200\t110\tACGTACGTAC\tIIIIIIIIII\nr$i\t147\tc1\t200\t60\t10M\t=\t100\t-110\tACGTACGTAC\tIIIIIIIIII\n"; done >>a.sam; samblaster --ignoreUnmated <a.sam 2>/dev/null | awk '$2>=1024{n++} END{exit n!=2}'
echo OK
