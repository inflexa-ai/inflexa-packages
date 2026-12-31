mk() { awk 'BEGIN{srand(7); printf ">c1\n"; for(i=0;i<20000;i++) printf "%s", substr("ACGT",int(rand()*4)+1,1); print ""}' > r.fa; awk 'NR==2{for(i=0;i<400;i++){p=(i*49)%19000+1; printf "@r%d\n%s\n+\n",i,substr($0,p,100); for(j=0;j<100;j++) printf "I"; print ""}}' r.fa > r.fq; }; mk
salmon index -t r.fa -i x -k 31 >/dev/null 2>&1; salmon quant -i x -l A -r r.fq -o q >/dev/null 2>&1; awk 'NR==2 && $5>300{f=1} END{exit !f}' q/quant.sf
echo OK
