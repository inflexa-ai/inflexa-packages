mk() { awk 'BEGIN{srand(7); printf ">c1\n"; for(i=0;i<20000;i++) printf "%s", substr("ACGT",int(rand()*4)+1,1); print ""}' > r.fa; awk 'NR==2{for(i=0;i<100;i++){p=i*150+1; printf "@r%d\n%s\n+\n",i,substr($0,p,100); for(j=0;j<100;j++) printf "I"; print ""}}' r.fa > r.fq; }; mk
bowtie2-build -q r.fa i; bowtie2 -x i -U r.fq -S o.sam 2>e || { rc=$?; cat e; exit "${rc}"; }; cat e; grep -q "100.00% overall" e
echo OK
