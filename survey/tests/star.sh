mk() { awk 'BEGIN{srand(7); printf ">c1\n"; for(i=0;i<20000;i++) printf "%s", substr("ACGT",int(rand()*4)+1,1); print ""}' > r.fa; awk 'NR==2{for(i=0;i<100;i++){p=i*150+1; printf "@r%d\n%s\n+\n",i,substr($0,p,100); for(j=0;j<100;j++) printf "I"; print ""}}' r.fa > r.fq; }; mk
mkdir g; STAR --runMode genomeGenerate --genomeDir g --genomeFastaFiles r.fa --genomeSAindexNbases 6 >/dev/null; STAR --genomeDir g --readFilesIn r.fq --outFileNamePrefix o/ >/dev/null || { cat Log.out | tail -5; false; }; [[ "$(grep -vc "^@" o/Aligned.out.sam)" -ge 95 ]]
echo OK
