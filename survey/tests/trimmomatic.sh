mk() { awk 'BEGIN{srand(7); printf ">c1\n"; for(i=0;i<20000;i++) printf "%s", substr("ACGT",int(rand()*4)+1,1); print ""}' > r.fa; awk 'NR==2{for(i=0;i<400;i++){p=(i*49)%19000+1; printf "@r%d\n%s\n+\n",i,substr($0,p,100); for(j=0;j<100;j++) printf "I"; print ""}}' r.fa > r.fq; }; mk
trimmomatic SE -phred33 r.fq o.fq HEADCROP:10 2>/dev/null; [[ "$(sed -n 2p o.fq | tr -d "\n" | wc -c)" -eq 90 ]]
echo OK
