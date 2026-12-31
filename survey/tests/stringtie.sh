printf "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:c1\tLN:20000\n" >a.sam; for i in $(seq 1 200); do printf "r%d\t0\tc1\t%d\t60\t50M50N50M\t*\t0\t0\t*\t*\tXS:A:+\tNH:i:1\n" "$i" "$((i/10+1000))"; done >>a.sam; stringtie a.sam -o o.gtf; grep -q "transcript" o.gtf
echo OK
