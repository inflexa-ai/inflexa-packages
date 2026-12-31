mk() { awk 'BEGIN{srand(7); printf ">c1\n"; for(i=0;i<20000;i++) printf "%s", substr("ACGT",int(rand()*4)+1,1); print ""}' > r.fa; awk 'NR==2{for(i=0;i<100;i++){p=i*150+1; printf "@r%d\n%s\n+\n",i,substr($0,p,100); for(j=0;j<100;j++) printf "I"; print ""}}' r.fa > r.fq; }; mk
bwa index r.fa 2>/dev/null; bwa mem r.fa r.fq 2>/dev/null > o.sam; [[ "$(grep -v "^@" o.sam | awk '$2==0' | wc -l)" -ge 99 ]]
echo OK
