mk() { awk 'BEGIN{srand(7); printf ">c1\n"; for(i=0;i<20000;i++) printf "%s", substr("ACGT",int(rand()*4)+1,1); print ""}' > r.fa; awk 'NR==2{for(i=0;i<100;i++){p=i*150+1; printf "@r%d\n%s\n+\n",i,substr($0,p,100); for(j=0;j<100;j++) printf "I"; print ""}}' r.fa > r.fq; }; mk
picard FastqToSam FASTQ=r.fq OUTPUT=u.bam SAMPLE_NAME=s QUIET=true 2>/dev/null; picard ValidateSamFile INPUT=u.bam IGNORE=MISSING_PLATFORM_VALUE 2>/dev/null | tee v; grep -q "No errors" v
ls /opt/tools/conda-meta | grep -E '^(picard|openjdk)-'
test -e /opt/tools/conda-meta/picard-3.5.0-*.json
if ls /opt/tools/conda-meta | grep -E '^(r|r-.*|_r-.*|bioconductor-.*)-[^-]*-[^-]*\.json$'; then echo 'tools has an R package'; exit 1; fi
echo 'tools has no R package'
test ! -e /opt/tools/bin/Rscript; test "$(command -v Rscript)" = /opt/env/bin/Rscript
awk 'BEGIN{srand(7); print "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:c1\tLN:200000\n@RG\tID:a\tSM:s\tLB:l\tPL:ILLUMINA"; for(j=0;j<50;j++){q=q "I";s=s "A"} for(i=0;i<2000;i++){p=100+i*80;t=200+int(rand()*100); printf "r%d\t99\tc1\t%d\t60\t50M\t=\t%d\t%d\t%s\t%s\tRG:Z:a\nr%d\t147\tc1\t%d\t60\t50M\t=\t%d\t-%d\t%s\t%s\tRG:Z:a\n",i,p,p+t-50,t,s,q,i,p+t-50,p,t,s,q}}' >x.sam
picard SortSam INPUT=x.sam OUTPUT=x.bam SORT_ORDER=coordinate QUIET=true 2>/dev/null
picard CollectInsertSizeMetrics INPUT=x.bam OUTPUT=m.txt HISTOGRAM_FILE=h.pdf QUIET=true 2>e || { tail -20 e; exit 1; }
wc -c h.pdf; grep -a -o 'Producer (R [0-9.]*)' h.pdf; r="$(Rscript -e 'cat(as.character(getRversion()))')"; grep -a -q "Producer (R ${r})" h.pdf; echo "plot by R ${r} of /opt/env"
echo OK
