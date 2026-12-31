mk() { awk 'BEGIN{srand(7); printf ">c1\n"; for(i=0;i<20000;i++) printf "%s", substr("ACGT",int(rand()*4)+1,1); print ""}' > r.fa; awk 'NR==2{for(i=0;i<400;i++){p=(i*49)%19000+1; printf "@r%d\n%s\n+\n",i,substr($0,p,100); for(j=0;j<100;j++) printf "I"; print ""}}' r.fa > r.fq; }; mk
gmap_build -D . -d x r.fa >/dev/null 2>&1; awk "NR==2{print \">q\\n\" substr(\$0,101,500)}" r.fa >q.fa; gmap -D . -d x -f samse q.fa 2>/dev/null | grep -q "500M"
echo OK
