mk() { awk 'BEGIN{srand(7); printf ">c1\n"; for(i=0;i<20000;i++) printf "%s", substr("ACGT",int(rand()*4)+1,1); print ""}' > r.fa; awk 'NR==2{srand(9); for(i=0;i<6000;i++){p=int(rand()*19900)+1; printf "@r%d\n%s\n+\n",i,substr($0,p,100); for(j=0;j<100;j++) printf "I"; print ""}}' r.fa > r.fq; }; mk
spades.py -s r.fq -o o -t 1 -m 4 --only-assembler >/dev/null; [[ -s o/contigs.fasta ]]
echo OK
