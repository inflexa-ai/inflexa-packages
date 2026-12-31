mk() { awk 'BEGIN{srand(7); printf ">c1\n"; for(i=0;i<20000;i++) printf "%s", substr("ACGT",int(rand()*4)+1,1); print ""}' > r.fa; awk 'NR==2{for(i=0;i<400;i++){p=(i*49)%19000+1; printf "@r%d\n%s\n+\n",i,substr($0,p,100); for(j=0;j<100;j++) printf "I"; print ""}}' r.fa > r.fq; }; mk
fold -w 80 r.fa >g.fa; subread-buildindex -o x g.fa >/dev/null 2>&1; subread-align -t 1 -i x -r r.fq --SAMoutput -o o.sam >/dev/null 2>&1; [[ "$(grep -v "^@" o.sam | awk '$2==0' | wc -l)" -ge 350 ]]
echo OK
